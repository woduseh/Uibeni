import { useCallback, useEffect, useRef, useState } from 'react';
import { isSameWorkspaceDir, patchSnapshotThumbs, reconcileSnapshot } from '../boardLogic';
import type { StudioClient } from '../client';
import type { StudioSnapshot, ThumbsReadyItem } from '../types';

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
  refreshOriginal: boolean;
  changedDirs: Set<string>;
  thumbnails: { workspaceDir: string; thumbs: ThumbsReadyItem[] }[];
  result?: Promise<boolean | undefined>;
};

export function useAtelierWorkspace(client: StudioClient, onWorkspaceSwitched: () => void) {
  const [workspaceDir, setWorkspaceDir] = useState('');
  const [snapshot, setSnapshot] = useState<StudioSnapshot | null>(null);
  const [recentWorkspaces, setRecentWorkspaces] = useState<string[]>(() => loadRecentWorkspaces());

  const [openingDir, setOpeningDir] = useState<string | null>(null);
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
    async function refresh(targetDir: string, silent = false, initialize?: () => Promise<unknown>) {
      const dir = targetDir.trim();
      if (!dir) {
        setErrorMessage('에셋 공방 폴더 경로를 입력해 주세요.');
        return false;
      }
      const pending = pendingRead.current;
      if (silent) {
        if (!active.current || !isSameWorkspaceDir(active.current.dir, dir)) return;
        if (pending && !isSameWorkspaceDir(pending.dir, dir)) {
          pending.refreshOriginal = true;
          return;
        }
      } else {
        setOpeningDir(dir);
        setErrorMessage(null);
      }
      if (pending && isSameWorkspaceDir(pending.dir, dir)) {
        pending.again = true;
        pending.visible ||= !silent;
        pending.invalidated ||= !silent;
        return pending.result;
      }
      const read: Read = {
        dir,
        visible: !silent,
        again: false,
        invalidated: false,
        refreshOriginal: Boolean(
          pending?.refreshOriginal ||
            (pending && active.current && isSameWorkspaceDir(pending.dir, active.current.dir)),
        ),
        changedDirs: new Set(),
        thumbnails: [],
      };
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
            read.changedDirs.clear();
            const owner = active.current;
            let next: StudioSnapshot;
            try {
              next = await client.loadSnapshot(dir);
            } catch (err) {
              read.again ||= Array.from(read.changedDirs).some((path) =>
                isSameWorkspaceDir(path, dir),
              );
              if (pendingRead.current === read && read.again) continue;
              throw err;
            }
            if (pendingRead.current !== read) return;
            if (read.invalidated) continue;

            // Watchers and thumbnail workers may finish before the IPC response.
            // Use the returned canonical path, including on first open and switches.
            const matches = (path: string) => isSameWorkspaceDir(next.workspace_dir, path);
            read.again ||= Array.from(read.changedDirs).some(matches);
            // A different input path can resolve to the same workshop. In that
            // case a deferred change belongs to this read, even on success.
            const switched = owner !== null && !matches(owner.dir);
            if (read.refreshOriginal && !switched) read.again = true;
            read.refreshOriginal = false;
            const ready = read.thumbnails.filter((event) => matches(event.workspaceDir));
            const incoming = ready.length
              ? patchSnapshotThumbs(
                  next,
                  ready.flatMap((event) => event.thumbs),
                )
              : next;
            if (!owner || switched) {
              active.current = { dir: next.workspace_dir };
              setView(active.current);
            }
            if (switched) {
              setErrorMessage(null);
              onWorkspaceSwitchedRef.current();
            }
            setSnapshot((prev) => reconcileSnapshot(prev, incoming));
            if (read.visible) {
              setWorkspaceDir(next.workspace_dir);
              if (client.isDesktop) setRecentWorkspaces(saveRecentWorkspace(next.workspace_dir));
              setStatusMessage(
                `${next.workspace_name} · 총 ${next.total_slots}개 슬롯 (잠금 ${next.locked_slots}, 가승인 ${next.staged_slots})`,
              );
              setOpeningDir(null);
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
            if (read.visible) setOpeningDir(null);
            // If opening another folder failed, updates to the original board
            // may have accumulated while it was waiting for the new snapshot.
            if (read.refreshOriginal && active.current) {
              void refresh(active.current.dir, true);
            }
          }
        }
      })();
      return read.result;
    },
    [client],
  );

  useEffect(() => {
    let unlisten: (() => void) | null = null;
    let disposed = false;
    const accepts = (dir: string) => active.current && isSameWorkspaceDir(active.current.dir, dir);
    async function connect() {
      const unsubscribe = await client.subscribeEvents({
        onChanged: ({ workspaceDir }) => {
          if (disposed) return;
          if (accepts(workspaceDir)) void refreshWorkspace(workspaceDir, true);
          else pendingRead.current?.changedDirs.add(workspaceDir);
        },
        onThumbsReady: (event) => {
          if (disposed) return;
          pendingRead.current?.thumbnails.push(event);
          if (accepts(event.workspaceDir)) {
            setSnapshot((prev) =>
              prev && isSameWorkspaceDir(prev.workspace_dir, event.workspaceDir)
                ? patchSnapshotThumbs(prev, event.thumbs)
                : prev,
            );
          }
        },
      });
      if (disposed) {
        unsubscribe?.();
        return;
      }
      unlisten = unsubscribe;
      const initial = await client.getInitialWorkspace();
      if (initial && !disposed && !active.current && !pendingRead.current) {
        setWorkspaceDir(initial);
        void refreshWorkspace(initial);
      }
    }
    void connect().catch((err) => {
      if (!disposed) setErrorMessage(String(err));
    });

    return () => {
      disposed = true;
      pendingRead.current = null;
      active.current = null;
      unlisten?.();
    };
  }, [client, refreshWorkspace]);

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
    loading: openingDir !== null,
    switching: Boolean(openingDir && view && !isSameWorkspaceDir(openingDir, view.dir)),
    statusMessage,
    setStatusMessage,
    errorMessage,
    setErrorMessage,
    refreshWorkspace,
    refreshAfterWrite,
  };
}
