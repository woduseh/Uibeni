import { useCallback, useEffect, useRef, useState } from 'react';
import { isSameWorkspaceDir, patchSnapshotThumbs } from '../boardLogic';
import type { StudioClient } from '../client';
import type { StudioSnapshot } from '../types';
import { useAtelierProgress } from './useAtelierProgress';

const RECENT_STORAGE_KEY = 'uibeni.recent_workspaces.v1';

function loadRecentWorkspaces(): string[] {
  try {
    const raw = window.localStorage.getItem(RECENT_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed)
      ? parsed.filter((v): v is string => typeof v === 'string' && v.trim().length > 0).slice(0, 8)
      : [];
  } catch {
    return [];
  }
}

function saveRecentWorkspace(dir: string): string[] {
  const trimmed = dir.trim();
  if (!trimmed) return loadRecentWorkspaces();
  const next = [trimmed, ...loadRecentWorkspaces().filter((d) => d !== trimmed)].slice(0, 8);
  try {
    window.localStorage.setItem(RECENT_STORAGE_KEY, JSON.stringify(next));
  } catch {
    return next;
  }
  return next;
}

type View = { dir: string };

type Read = {
  dir: string;
  visible: boolean;
  again: boolean;
  invalidated: boolean;
  result?: Promise<boolean | undefined>;
};

export function useAtelierWorkspace(client: StudioClient, onWorkspaceSwitched: () => void) {
  const [workspaceDir, setWorkspaceDir] = useState('');
  const [snapshot, setSnapshot] = useState<StudioSnapshot | null>(null);
  const [recentWorkspaces, setRecentWorkspaces] = useState<string[]>(() => loadRecentWorkspaces());

  const {
    liveProgressBySlot,
    livePreviewBySlot,
    clearProgress,
    applyPreview,
    applyProgress,
    syncProgress,
  } = useAtelierProgress();

  const [loading, setLoading] = useState(false);
  const [statusMessage, setStatusMessage] = useState(
    '에셋 공방 폴더를 열면 실시간 검수 보드가 연결됩니다.',
  );
  const [errorMessage, setErrorMessage] = useState<string | null>(null);

  const active = useRef<View | null>(null);
  const [view, setView] = useState<View | null>(null);
  const pendingRead = useRef<Read | null>(null);

  const onWorkspaceSwitchedRef = useRef(onWorkspaceSwitched);
  onWorkspaceSwitchedRef.current = onWorkspaceSwitched;

  const currentDir = useCallback(
    () => (view !== null && view === active.current ? view.dir : null),
    [view],
  );
  const refreshWorkspace = useCallback(
    async (targetDir: string, silent = false, initialize?: () => Promise<unknown>) => {
      const dir = targetDir.trim();
      if (!dir) {
        setErrorMessage('에셋 공방 폴더 경로를 입력해 주세요.');
        return false;
      }
      const pending = pendingRead.current;
      if (silent) {
        if (!active.current || !isSameWorkspaceDir(active.current.dir, dir)) return;
        if (pending && !isSameWorkspaceDir(pending.dir, dir)) return;
      } else {
        setLoading(true);
        setErrorMessage(null);
      }
      if (pending && isSameWorkspaceDir(pending.dir, dir)) {
        pending.again = true;
        pending.visible ||= !silent;
        pending.invalidated ||= !silent;
        return pending.result;
      }

      const read: Read = { dir, visible: !silent, again: false, invalidated: false };
      pendingRead.current = read;
      read.result = (async () => {
        try {
          if (initialize) {
            await initialize();
            if (pendingRead.current !== read) return;
          }
          do {
            read.again = false;
            read.invalidated = false;
            const owner = active.current;
            let next: StudioSnapshot;
            try {
              next = await client.loadSnapshot(dir);
            } catch (err) {
              if (pendingRead.current === read && read.again) continue;
              throw err;
            }
            if (pendingRead.current !== read) return;
            if (read.invalidated) continue;

            const switched = owner !== null && !isSameWorkspaceDir(owner.dir, next.workspace_dir);
            if (!owner || switched) {
              active.current = { dir: next.workspace_dir };
              setView(active.current);
            }
            if (switched) {
              setErrorMessage(null);
              onWorkspaceSwitchedRef.current();
            }
            syncProgress(next, switched);
            setSnapshot(next);
            if (read.visible) {
              setWorkspaceDir(next.workspace_dir);
              if (client.isDesktop) setRecentWorkspaces(saveRecentWorkspace(next.workspace_dir));
              setStatusMessage(
                `${next.workspace_name} · 총 ${next.total_slots}개 슬롯 (잠금 ${next.locked_slots}, 가승인 ${next.staged_slots})`,
              );
              setLoading(false);
              read.visible = false;
            }
          } while (read.again);
          return true;
        } catch (err) {
          if (pendingRead.current !== read) return;
          setErrorMessage((message) => message ?? String(err));
          return false;
        } finally {
          if (pendingRead.current === read) {
            pendingRead.current = null;
            if (read.visible) setLoading(false);
          }
        }
      })();
      return read.result;
    },
    [client, syncProgress],
  );

  useEffect(() => {
    let unlisten: (() => void) | null = null;
    let disposed = false;
    const accepts = (dir: string) =>
      !disposed && active.current && isSameWorkspaceDir(active.current.dir, dir);
    void client.getInitialWorkspace().then((initial) => {
      if (initial && !disposed && !active.current && !pendingRead.current) {
        setWorkspaceDir(initial);
        void refreshWorkspace(initial);
      }
    });
    void client
      .subscribeEvents({
        onChanged: ({ workspaceDir }) => {
          if (accepts(workspaceDir)) void refreshWorkspace(workspaceDir, true);
        },
        onProgress: ({ workspaceDir, progress, slotId }) => {
          if (!accepts(workspaceDir)) return;
          if (progress) applyProgress(progress);
          else clearProgress(slotId);
        },
        onPreview: ({ workspaceDir, preview }) => {
          if (accepts(workspaceDir)) applyPreview(preview);
        },
        onThumbsReady: ({ workspaceDir, thumbs }) => {
          if (accepts(workspaceDir)) {
            setSnapshot((prev) => (prev ? patchSnapshotThumbs(prev, thumbs) : prev));
          }
        },
        onJob: ({ workspaceDir, job }) => {
          if (!accepts(workspaceDir) || typeof job.slot_id !== 'string') return;
          if (['completed', 'failed', 'cancelled', 'uncertain'].includes(String(job.status))) {
            clearProgress(job.slot_id, typeof job.job_id === 'string' ? job.job_id : undefined);
          }
        },
      })
      .then((fn) => {
        if (disposed) fn?.();
        else unlisten = fn;
      });

    return () => {
      disposed = true;
      pendingRead.current = null;
      active.current = null;
      unlisten?.();
    };
  }, [client, refreshWorkspace, applyProgress, applyPreview, clearProgress]);

  const refreshAfterWrite = useCallback(() => {
    const dir = currentDir();
    if (!dir) return;
    const read = pendingRead.current;
    if (read && isSameWorkspaceDir(read.dir, dir)) read.invalidated = true;
    void refreshWorkspace(dir, true);
  }, [currentDir, refreshWorkspace]);

  return {
    workspaceDir,
    setWorkspaceDir,
    currentDir,
    snapshot,
    setSnapshot,
    recentWorkspaces,
    loading,
    statusMessage,
    setStatusMessage,
    errorMessage,
    setErrorMessage,
    liveProgressBySlot,
    livePreviewBySlot,
    clearProgress,
    refreshWorkspace,
    refreshAfterWrite,
  };
}
