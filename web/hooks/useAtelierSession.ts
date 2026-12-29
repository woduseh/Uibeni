import { useCallback, useEffect, useRef, useState } from 'react';
import { recalcSnapshot } from '../boardLogic';
import type { StudioClient } from '../client';
import type {
  CropRect,
  DoctorReport,
  EnvStatusReport,
  ExplainedSlotSpec,
  ExportReport,
  GcReport,
  IngestCandidateOptions,
  PreflightSummary,
  RerollOptions,
  StudioExportOptions,
  StudioSlotView,
  ToastItem,
} from '../types';
import { useAtelierWorkspace } from './useAtelierWorkspace';

type BatchOptions = {
  slotIds: string[];
  samplesPerSlot: number;
  maxAnlas: number;
  maxImages?: number;
};

export interface UseAtelierSessionOptions {
  client: StudioClient;
  onWorkspaceSwitched?: () => void;
}

export type AtelierSession = ReturnType<typeof useAtelierSession>;

export function useAtelierSession({ client, onWorkspaceSwitched }: UseAtelierSessionOptions) {
  const [maxAnlas, setMaxAnlas] = useState(0);

  const [exportReport, setExportReport] = useState<ExportReport | null>(null);
  const [preflightLoading, setPreflightLoading] = useState(false);
  const [preflightSummary, setPreflightSummary] = useState<PreflightSummary | null>(null);
  const [doctorLoading, setDoctorLoading] = useState(false);
  const [doctorReport, setDoctorReport] = useState<DoctorReport | null>(null);
  const [envLoading, setEnvLoading] = useState(false);
  const [envStatus, setEnvStatus] = useState<EnvStatusReport | null>(null);
  const [gcPreviewLoading, setGcPreviewLoading] = useState(false);
  const [gcPreview, setGcPreview] = useState<GcReport | null>(null);

  const [busy, setBusy] = useState(false);
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const toastTimersRef = useRef<Map<string, number>>(new Map());
  const lastWrite = useRef<Promise<boolean> | null>(null);
  const preflight = useRef<symbol | null>(null);
  const doctorCheck = useRef<symbol | null>(null);
  const envCheck = useRef<symbol | null>(null);
  const gcCheck = useRef<symbol | null>(null);

  const {
    workspaceDir,
    setWorkspaceDir,
    currentDir,
    snapshot,
    setSnapshot,
    recentWorkspaces,
    loading,
    switching,
    statusMessage,
    setStatusMessage,
    errorMessage,
    setErrorMessage,
    refreshWorkspace,
    refreshAfterWrite,
  } = useAtelierWorkspace(client, () => {
    for (const timer of toastTimersRef.current.values()) window.clearTimeout(timer);
    toastTimersRef.current.clear();
    lastWrite.current = null;
    preflight.current = null;
    doctorCheck.current = null;
    envCheck.current = null;
    gcCheck.current = null;
    setToasts([]);
    setMaxAnlas(0);
    setBusy(false);
    setExportReport(null);
    setPreflightSummary(null);
    setPreflightLoading(false);
    setDoctorReport(null);
    setDoctorLoading(false);
    setEnvStatus(null);
    setEnvLoading(false);
    setGcPreview(null);
    setGcPreviewLoading(false);
    onWorkspaceSwitched?.();
  });

  const dismissToast = useCallback((id: string) => {
    const timer = toastTimersRef.current.get(id);
    if (timer !== undefined) {
      window.clearTimeout(timer);
      toastTimersRef.current.delete(id);
    }
    setToasts((prev) => prev.filter((t) => t.id !== id));
  }, []);

  const pushToast = useCallback(
    (
      message: string,
      opts?: { tone?: ToastItem['tone']; actionLabel?: string; onAction?: () => void },
    ) => {
      setStatusMessage(message);
      const id = `toast_${Date.now()}_${Math.random().toString(36).slice(2, 7)}`;
      const item: ToastItem = {
        id,
        message,
        tone: opts?.tone ?? 'info',
        actionLabel: opts?.actionLabel,
        onAction: opts?.onAction,
      };
      setToasts((prev) => [...prev.slice(-2), item]);
      const timeoutMs = opts?.actionLabel ? 7000 : 4200;
      const timer = window.setTimeout(() => {
        dismissToast(id);
      }, timeoutMs);
      toastTimersRef.current.set(id, timer);
    },
    [dismissToast, setStatusMessage],
  );

  const modalToasts = errorMessage
    ? [...toasts.slice(-2), { id: 'save-error', message: errorMessage, tone: 'warn' as const }]
    : toasts;
  function dismissModalToast(id: string) {
    if (id === 'save-error') setErrorMessage(null);
    else dismissToast(id);
  }

  useEffect(() => {
    const timers = toastTimersRef.current;
    return () => {
      for (const timer of timers.values()) {
        window.clearTimeout(timer);
      }
      timers.clear();
    };
  }, []);

  const createWorkspace = useCallback(
    async (...args: Parameters<StudioClient['initWorkspace']>) => {
      if (await refreshWorkspace(args[0], false, () => client.initWorkspace(...args))) {
        pushToast(`새 공방 ${args[1]} 초기화 완료`, { tone: 'ok' });
      }
    },
    [client, pushToast, refreshWorkspace],
  );

  const mutate = useCallback(
    async <T>(
      send: (dir: string) => Promise<T>,
      commit: (response: T) => void,
    ): Promise<boolean> => {
      const dir = currentDir();
      if (!dir) return false;
      setErrorMessage(null);
      const run = async () => {
        if (!currentDir()) return false;
        try {
          const response = await send(dir);
          if (!currentDir()) return false;
          commit(response);
          return true;
        } catch (err) {
          if (currentDir()) setErrorMessage(String(err));
          return false;
        } finally {
          refreshAfterWrite();
        }
      };

      setBusy(true);
      const operation = lastWrite.current ? lastWrite.current.then(run) : run();
      lastWrite.current = operation;
      try {
        return (await operation) && currentDir() !== null;
      } finally {
        if (currentDir() && operation === lastWrite.current) {
          lastWrite.current = null;
          setBusy(false);
        }
      }
    },
    [currentDir, refreshAfterWrite, setErrorMessage],
  );

  const updateSlots = useCallback(
    (map: (slot: StudioSlotView) => StudioSlotView) => {
      setSnapshot((prev) =>
        prev ? recalcSnapshot({ ...prev, slots: prev.slots.map(map) }) : prev,
      );
    },
    [setSnapshot],
  );

  const stageSlotCandidate = useCallback(
    (slot: StudioSlotView, candidateId: string) =>
      mutate(
        (dir) => client.stagePick(dir, slot.id, candidateId),
        () => {
          updateSlots((s) =>
            s.id === slot.id
              ? { ...s, selection: { state: 'staged', candidate_id: candidateId } }
              : s,
          );
          const badge = slot.candidates.find((c) => c.id === candidateId)?.badge ?? '';
          pushToast(`${slot.id} ${badge} 가승인(staged)`);
        },
      ),
    [client, mutate, pushToast, updateSlots],
  );

  const lockSlotCandidate = useCallback(
    (slot: StudioSlotView, candidateId: string) =>
      mutate(
        (dir) => client.lockPick(dir, slot.id, candidateId),
        () => {
          updateSlots((s) =>
            s.id === slot.id
              ? { ...s, selection: { state: 'locked', candidate_id: candidateId } }
              : s,
          );
          pushToast(`${slot.id} 최종 잠금(locked) 확정`, { tone: 'ok' });
        },
      ),
    [client, mutate, pushToast, updateSlots],
  );

  const lockAllStaged = useCallback(
    () =>
      mutate(
        (dir) => client.lockAllStaged(dir),
        ({ locked_count }) => {
          pushToast(`가승인 ${locked_count}개 슬롯을 한 번에 최종 잠금했어요.`, { tone: 'ok' });
        },
      ),
    [client, mutate, pushToast],
  );

  const lockSelectedStaged = useCallback(
    async (slotIds: string[]) => {
      if (!snapshot || slotIds.length === 0) return false;
      const selected = new Set(slotIds);
      const targets = new Map<string, string>();
      for (const slot of snapshot.slots) {
        if (selected.has(slot.id) && slot.selection.state === 'staged') {
          targets.set(slot.id, slot.selection.candidate_id);
        }
      }
      if (targets.size === 0) return false;
      return mutate(
        (dir) => client.lockSelectedStaged(dir, Object.fromEntries(targets)),
        ({ locked_count }) => {
          if (locked_count !== targets.size) {
            throw new Error(`선택한 ${targets.size}개 중 ${locked_count}개만 잠금이 확인됐어요.`);
          }
          updateSlots((s) =>
            s.selection.state === 'staged' && s.selection.candidate_id === targets.get(s.id)
              ? { ...s, selection: { state: 'locked', candidate_id: s.selection.candidate_id } }
              : s,
          );
          pushToast(`선택한 가승인 ${locked_count}개 슬롯을 최종 잠금했어요.`, { tone: 'ok' });
        },
      );
    },
    [client, snapshot, mutate, pushToast, updateSlots],
  );

  const unlockSlot = useCallback(
    (slot: StudioSlotView) =>
      mutate(
        (dir) => client.unlockSlot(dir, slot.id),
        () => {
          updateSlots((s) =>
            s.id === slot.id && s.selection.state === 'locked'
              ? { ...s, selection: { state: 'staged', candidate_id: s.selection.candidate_id } }
              : s,
          );
          pushToast(`${slot.id} 잠금 해제`);
        },
      ),
    [client, mutate, pushToast, updateSlots],
  );

  const unlockSelectedLocked = useCallback(
    async (slotIds: string[]) => {
      if (!snapshot || slotIds.length === 0) return false;
      const selected = new Set(slotIds);
      const targets: string[] = [];
      for (const slot of snapshot.slots) {
        if (selected.has(slot.id) && slot.selection.state === 'locked') {
          targets.push(slot.id);
        }
      }
      if (targets.length === 0) return false;
      const targetSet = new Set(targets);
      return mutate(
        (dir) => client.unlockSlots(dir, targets),
        ({ unlocked_count }) => {
          updateSlots((s) =>
            targetSet.has(s.id) && s.selection.state === 'locked'
              ? { ...s, selection: { state: 'staged', candidate_id: s.selection.candidate_id } }
              : s,
          );
          pushToast(
            unlocked_count > 0
              ? `선택한 잠금 ${unlocked_count}개 슬롯을 가승인으로 해제했어요.`
              : '선택한 슬롯이 이미 잠금 해제 상태예요.',
          );
        },
      );
    },
    [client, snapshot, mutate, pushToast, updateSlots],
  );

  const unstageSlot = useCallback(
    (slot: StudioSlotView) =>
      mutate(
        (dir) => client.unstageSlot(dir, slot.id),
        () => {
          updateSlots((s) =>
            s.id === slot.id && s.selection.state === 'staged'
              ? { ...s, selection: { state: 'empty' } }
              : s,
          );
          pushToast(`${slot.id} 가승인 해제`);
        },
      ),
    [client, mutate, pushToast, updateSlots],
  );

  const unstageSelectedStaged = useCallback(
    async (slotIds: string[]) => {
      if (!snapshot || slotIds.length === 0) return false;
      const selected = new Set(slotIds);
      const targets: string[] = [];
      for (const slot of snapshot.slots) {
        if (selected.has(slot.id) && slot.selection.state === 'staged') {
          targets.push(slot.id);
        }
      }
      if (targets.length === 0) return false;
      const targetSet = new Set(targets);
      return mutate(
        (dir) => client.unstageSlots(dir, targets),
        ({ unstaged_count }) => {
          updateSlots((s) =>
            targetSet.has(s.id) && s.selection.state === 'staged'
              ? { ...s, selection: { state: 'empty' } }
              : s,
          );
          pushToast(
            unstaged_count > 0
              ? `선택한 가승인 ${unstaged_count}개 슬롯을 해제했어요.`
              : '선택한 슬롯이 이미 미선정 상태예요.',
          );
        },
      );
    },
    [client, snapshot, mutate, pushToast, updateSlots],
  );

  const rerollSlot = useCallback(
    async (slot: StudioSlotView, options?: Partial<RerollOptions>) => {
      if (!currentDir()) return;
      if (slot.selection.state === 'locked') {
        setErrorMessage(`${slot.id} 슬롯은 잠금 상태입니다. 먼저 잠금을 해제해 주세요.`);
        return;
      }
      const samples = options?.samplesPerSlot ?? 1;
      const est = slot.estimated_anlas * samples;
      const budget = options?.maxAnlas ?? maxAnlas;
      if (est > budget) {
        setErrorMessage(
          `${slot.id} 리롤에는 예상 ${est} Anlas가 필요합니다. Anlas 상한(${budget})을 올려 주세요.`,
        );
        return;
      }
      await mutate(
        (dir) =>
          client.rerollSlot(dir, slot.id, {
            samplesPerSlot: samples,
            maxAnlas: budget,
            seed: options?.seed,
            paramsOverride: options?.paramsOverride,
          }),
        () => {
          const seedNote = options?.seed != null ? ` (시드 ${options.seed})` : '';
          pushToast(`${slot.id} 리롤 ${samples}건${seedNote}을 큐에 등록했어요.`, { tone: 'ok' });
        },
      );
    },
    [client, currentDir, mutate, maxAnlas, pushToast, setErrorMessage],
  );

  const unrejectCandidate = useCallback(
    async (slotId: string, candidateId: string) => {
      await mutate(
        (dir) => client.unrejectCandidate(dir, slotId, candidateId),
        ({ restored_count }) => {
          if (restored_count > 0) pushToast(`${slotId} 폐기 후보를 복원했어요.`, { tone: 'ok' });
        },
      );
    },
    [client, mutate, pushToast],
  );

  const ingestSlotCandidate = useCallback(
    async (slot: StudioSlotView, options: IngestCandidateOptions): Promise<string | null> => {
      const trimmedPath = options.imagePath.trim();
      if (!trimmedPath) return null;
      let createdId: string | null = null;
      const ok = await mutate(
        (dir) => client.ingestCandidate(dir, slot.id, { ...options, imagePath: trimmedPath }),
        (report) => {
          const item = report.items[0];
          createdId = item?.candidate_id ?? null;
          const stageNote = item?.locked ? ' (잠금)' : item?.staged ? ' (가승인)' : '';
          pushToast(`${slot.id} 외부 이미지 편입 완료${stageNote}`, { tone: 'ok' });
        },
      );
      return ok ? createdId : null;
    },
    [client, mutate, pushToast],
  );

  const pickImageFile = useCallback(() => client.pickImageFile(), [client]);
  const pickFolder = useCallback(() => client.pickFolder(), [client]);

  const listRejected = useCallback(
    (slotId: string) => {
      const dir = currentDir();
      return dir ? client.listRejected(dir, slotId) : Promise.resolve([]);
    },
    [client, currentDir],
  );

  const rejectCandidate = useCallback(
    async (slot: StudioSlotView, candidateId: string) => {
      if (!currentDir()) return;
      if (slot.selection.state === 'locked' && slot.selection.candidate_id === candidateId) {
        setErrorMessage(`${slot.id} 슬롯의 최종 잠금 선정본은 잠금 해제 후 폐기할 수 있어요.`);
        return;
      }
      await mutate(
        (dir) => client.rejectCandidate(dir, slot.id, candidateId),
        () => {
          updateSlots((s) => {
            if (s.id !== slot.id || !s.candidates.some((c) => c.id === candidateId)) return s;
            const remaining = s.candidates
              .filter((c) => c.id !== candidateId)
              .map((c, idx) => ({ ...c, badge: `#${idx + 1}` }));
            const resetSel =
              s.selection.state === 'staged' && s.selection.candidate_id === candidateId;
            return {
              ...s,
              candidates: remaining,
              rejected_count: s.rejected_count + 1,
              selection: resetSel ? { state: 'empty' } : s.selection,
            };
          });
          pushToast(`${slot.id} 후보 1건을 폐기했어요.`, {
            tone: 'info',
            actionLabel: '실행 취소',
            onAction: () => void unrejectCandidate(slot.id, candidateId),
          });
        },
      );
    },
    [client, currentDir, mutate, pushToast, updateSlots, unrejectCandidate, setErrorMessage],
  );

  const saveCrop = useCallback(
    (slot: StudioSlotView, crop: CropRect | null) =>
      mutate(
        (dir) => client.setSlotCrop(dir, slot.id, crop),
        () => {
          updateSlots((s) => (s.id === slot.id ? { ...s, crop } : s));
          pushToast(crop ? `${slot.id} 프레이밍 크롭 저장 완료` : `${slot.id} 크롭 원본 복원`, {
            tone: 'ok',
          });
        },
      ),
    [client, mutate, pushToast, updateSlots],
  );

  const saveCropBatch = useCallback(
    async (slotIds: string[], crop: CropRect | null) => {
      if (slotIds.length === 0) return false;
      const ids = new Set(slotIds);
      return mutate(
        (dir) => client.setCropBatch(dir, slotIds, crop),
        ({ updated_count }) => {
          updateSlots((s) => (ids.has(s.id) ? { ...s, crop } : s));
          pushToast(`${updated_count}개 슬롯에 동일 프레이밍 크롭을 일괄 적용했어요.`, {
            tone: 'ok',
          });
        },
      );
    },
    [client, mutate, pushToast, updateSlots],
  );

  const submitBatch = useCallback(
    async (action: 'enqueueBatch' | 'refineBatch', opts: BatchOptions) => {
      const label = action === 'enqueueBatch' ? '생성' : '리파인';
      await mutate(
        (dir) => client[action](dir, opts),
        ({ enqueued, message }) => {
          pushToast(
            enqueued > 0
              ? `${label} 작업 ${enqueued}건을 큐에 등록했어요.`
              : (message ?? '등록할 슬롯이 없습니다.'),
            { tone: enqueued > 0 ? 'ok' : 'info' },
          );
        },
      );
    },
    [client, mutate, pushToast],
  );

  const runBatchEnqueue = useCallback(
    (opts: BatchOptions) => submitBatch('enqueueBatch', opts),
    [submitBatch],
  );
  const runBatchRefine = useCallback(
    (opts: BatchOptions) => submitBatch('refineBatch', opts),
    [submitBatch],
  );

  const runPreflight = useCallback(
    async (refreshCache = true) => {
      const dir = currentDir();
      if (!dir) return;
      setPreflightLoading(true);
      setPreflightSummary(null);
      setErrorMessage(null);
      const check = Symbol();
      preflight.current = check;
      try {
        const result = await client.runPreflight(dir, refreshCache);
        if (!currentDir() || preflight.current !== check) return;
        setPreflightSummary(result);
        return true;
      } catch (err) {
        if (!currentDir() || preflight.current !== check) return;
        setErrorMessage(String(err));
        return false;
      } finally {
        if (currentDir() && preflight.current === check) {
          preflight.current = null;
          setPreflightLoading(false);
        }
      }
    },
    [client, currentDir, setErrorMessage],
  );

  const explainSlot = useCallback(
    async (slotId: string): Promise<ExplainedSlotSpec | null> => {
      const dir = currentDir();
      if (!dir) return null;
      const report = await client.explainSlot(dir, slotId);
      return currentDir() ? (report.slots[0] ?? null) : null;
    },
    [client, currentDir],
  );

  const cancelSlotJob = useCallback(
    async (slotId: string) => {
      await mutate(
        (dir) => client.controlBatch(dir, 'cancel', { slotIds: [slotId] }),
        (res) => {
          const draining = Number(res.draining_running ?? 0);
          pushToast(
            draining > 0
              ? `${slotId} 취소 요청됨 · 이미 전송된 NovelAI 결과는 후보로 보존해요.`
              : `${slotId} 생성을 중단했어요.`,
            { tone: draining > 0 ? 'info' : 'warn' },
          );
        },
      );
    },
    [client, mutate, pushToast],
  );

  const runQueueAction = useCallback(
    async (action: 'pause' | 'resume' | 'cancel' | 'recover', discard?: boolean) => {
      await mutate(
        (dir) => client.controlBatch(dir, action, { acknowledgeDiscard: discard }),
        (res) => {
          if (action === 'cancel') {
            const draining = Number(res.draining_running ?? 0);
            const pending = Number(res.cancelled_pending ?? 0);
            const running = Number(res.cancelled_running ?? 0);
            pushToast(
              draining > 0
                ? `대기 ${pending}건 취소 · 전송 중 NovelAI ${draining}건은 결과 보존 후 종료해요.`
                : `배치 작업 취소 완료 (대기 ${pending}건, 실행 ${running}건)`,
              { tone: draining > 0 ? 'info' : 'warn' },
            );
          } else if (
            action === 'recover' &&
            Array.isArray(res.unrecoverable) &&
            res.unrecoverable.length > 0
          ) {
            pushToast(`아직 결과를 확인할 수 없는 작업이 ${res.unrecoverable.length}건 있어요.`, {
              tone: 'warn',
            });
          } else {
            const msgMap = {
              pause: '배치 큐를 일시정지했어요.',
              resume: '배치 큐를 재개했어요.',
              recover: discard
                ? '회수 불가 불확실(uncertain) 작업을 자동 재제출 없이 정리했어요.'
                : '불확실(uncertain) 작업 결과 회수 및 재연결을 점검했어요.',
            };
            pushToast(msgMap[action]);
          }
        },
      );
    },
    [client, mutate, pushToast],
  );

  const runDoctor = useCallback(async () => {
    const dir = currentDir();
    if (!dir) return;
    setDoctorLoading(true);
    setDoctorReport(null);
    setErrorMessage(null);
    const check = Symbol();
    doctorCheck.current = check;
    try {
      const result = await client.runDoctor(dir);
      if (!currentDir() || doctorCheck.current !== check) return;
      setDoctorReport(result);
      return true;
    } catch (err) {
      if (!currentDir() || doctorCheck.current !== check) return;
      setErrorMessage(String(err));
      return false;
    } finally {
      if (currentDir() && doctorCheck.current === check) {
        doctorCheck.current = null;
        setDoctorLoading(false);
      }
    }
  }, [client, currentDir, setErrorMessage]);

  const runEnvStatus = useCallback(async () => {
    setEnvLoading(true);
    setEnvStatus(null);
    setErrorMessage(null);
    const check = Symbol();
    envCheck.current = check;
    try {
      const result = await client.checkEnvStatus();
      if (envCheck.current !== check) return;
      setEnvStatus(result);
      return true;
    } catch (err) {
      if (envCheck.current !== check) return;
      setErrorMessage(String(err));
      return false;
    } finally {
      if (envCheck.current === check) {
        envCheck.current = null;
        setEnvLoading(false);
      }
    }
  }, [client, setErrorMessage]);

  const previewGc = useCallback(async () => {
    const dir = currentDir();
    if (!dir) return;
    setGcPreviewLoading(true);
    setErrorMessage(null);
    const check = Symbol();
    gcCheck.current = check;
    try {
      const report = await client.gcAtelier(dir, true);
      if (!currentDir() || gcCheck.current !== check) return;
      const total =
        report.removed_rejected_files + report.removed_orphan_thumbs + report.removed_temp_sheets;
      if (total === 0) {
        setGcPreview(null);
        pushToast('정리할 임시 파일이나 폐기 후보가 없어요.');
      } else {
        setGcPreview(report);
      }
    } catch (err) {
      if (!currentDir() || gcCheck.current !== check) return;
      setErrorMessage(String(err));
    } finally {
      if (currentDir() && gcCheck.current === check) {
        gcCheck.current = null;
        setGcPreviewLoading(false);
      }
    }
  }, [client, currentDir, pushToast, setErrorMessage]);

  const clearGcPreview = useCallback(() => {
    setGcPreview(null);
  }, []);

  const runGc = useCallback(async () => {
    await mutate(
      (dir) => client.gcAtelier(dir, false),
      (res) => {
        setGcPreview(null);
        const kb = Math.round(res.freed_bytes / 1024);
        pushToast(
          `임시 파일 정리 완료 · 폐기 ${res.removed_rejected_files}, 썸네일 ${res.removed_orphan_thumbs}, 시트 ${res.removed_temp_sheets} (${kb} KB)`,
          { tone: 'ok' },
        );
      },
    );
  }, [client, mutate, pushToast]);

  const runExport = useCallback(
    async (opts: StudioExportOptions) => {
      if (!currentDir()) return;
      setExportReport(null);
      await mutate(
        (dir) => client.exportAtelier(dir, opts),
        (report) => {
          setExportReport(report);
          const warningCount = report.warnings?.length ?? 0;
          const warning = warningCount ? ` · 경고 ${warningCount}건` : '';
          pushToast(
            `${opts.dryRun ? '모의 배포' : '배포 완료'} ${report.exported_count}장 (변경 없음 ${report.unchanged_count ?? 0})${warning}`,
            { tone: warningCount ? 'warn' : 'ok' },
          );
        },
      );
    },
    [client, currentDir, mutate, pushToast],
  );

  return {
    workspaceDir,
    setWorkspaceDir,
    snapshot,
    recentWorkspaces,
    maxAnlas,
    setMaxAnlas,
    exportReport,
    setExportReport,
    preflightLoading,
    preflightSummary,
    doctorLoading,
    doctorReport,
    envLoading,
    envStatus,
    gcPreviewLoading,
    gcPreview,
    loading,
    switching,
    busy,
    createWorkspace,
    statusMessage,
    errorMessage,
    setErrorMessage,
    toasts,
    dismissToast,
    modalToasts,
    dismissModalToast,
    pushToast,
    refreshWorkspace,
    stageSlotCandidate,
    lockSlotCandidate,
    lockAllStaged,
    lockSelectedStaged,
    unlockSlot,
    unlockSelectedLocked,
    unstageSlot,
    unstageSelectedStaged,
    ingestSlotCandidate,
    pickImageFile,
    pickFolder,
    rerollSlot,
    rejectCandidate,
    unrejectCandidate,
    listRejected,
    saveCrop,
    saveCropBatch,
    runBatchEnqueue,
    runBatchRefine,
    runPreflight,
    runDoctor,
    runEnvStatus,
    explainSlot,
    cancelSlotJob,
    runQueueAction,
    previewGc,
    clearGcPreview,
    runGc,
    runExport,
  };
}
