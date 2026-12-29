import { AlertTriangle, Pause, Play, RotateCw, Trash2, X, XCircle } from 'lucide-react';
import type { GcReport, JobRecord, StudioQueueSummary } from '../types';

interface QueueDrawerProps {
  open: boolean;
  queue: StudioQueueSummary;
  busy: boolean;
  statusMessage: string;
  gcPreview?: GcReport | null;
  gcPreviewLoading?: boolean;
  onQueueAction: (action: 'pause' | 'resume' | 'cancel' | 'recover', discard?: boolean) => void;
  onPreviewGc?: () => void;
  onCancelGc?: () => void;
  onRunGc: () => void;
  onSelectSlot: (slotId: string) => void;
  onClose: () => void;
}

function jobStatusLabel(status: JobRecord['status']): string {
  switch (status) {
    case 'queued':
      return '대기';
    case 'waiting_anchor':
      return '앵커 대기';
    case 'submitting':
      return '전송 중';
    case 'running':
      return '생성 중';
    case 'cancelling':
      return '결과 보존 중';
    case 'completed':
      return '완료';
    case 'failed':
      return '실패';
    case 'cancelled':
      return '취소됨';
    case 'uncertain':
      return '확인 필요';
  }
}

function jobStatusClass(status: JobRecord['status']): string {
  switch (status) {
    case 'completed':
      return 'tone-ok';
    case 'failed':
      return 'tone-beni';
    case 'uncertain':
      return 'tone-warn';
    case 'running':
    case 'submitting':
    case 'cancelling':
      return 'tone-gold';
    default:
      return 'tone-muted';
  }
}

export function QueueDrawer({
  open,
  queue,
  busy,
  statusMessage,
  gcPreview = null,
  gcPreviewLoading = false,
  onQueueAction,
  onPreviewGc,
  onCancelGc,
  onRunGc,
  onSelectSlot,
  onClose,
}: QueueDrawerProps) {
  if (!open) return null;

  const { counts, lease, paused, recent_jobs } = queue;
  const activeTotal =
    counts.queued + counts.running + counts.submitting + counts.cancelling + counts.waiting_anchor;

  return (
    <section className="queue-drawer" aria-label="작업 큐 및 로그 모니터">
      <div className="queue-drawer-head">
        <div className="queue-drawer-title">
          <h2>작업 큐 · 실행 로그</h2>
          <span className="queue-drawer-sub num">
            워커 {lease?.active ? `실행 중 (PID ${lease.pid})` : paused ? '일시정지' : '유휴'} ·{' '}
            {statusMessage}
          </span>
        </div>

        <div className="queue-drawer-controls">
          {activeTotal > 0 || paused ? (
            <button
              type="button"
              className="btn-secondary"
              disabled={busy}
              onClick={() => onQueueAction(paused ? 'resume' : 'pause')}
            >
              {paused ? <Play size={15} /> : <Pause size={15} />}
              <span>{paused ? '재개' : '일시정지'}</span>
            </button>
          ) : null}

          {activeTotal > 0 ? (
            <button
              type="button"
              className="btn-secondary"
              disabled={busy}
              onClick={() => onQueueAction('cancel')}
            >
              <XCircle size={15} />
              <span>대기 취소</span>
            </button>
          ) : null}

          {counts.uncertain > 0 ? (
            <>
              <button
                type="button"
                className="btn-secondary btn-warn"
                disabled={busy}
                onClick={() => onQueueAction('recover', false)}
                title="ComfyUI 완료 결과를 회수합니다"
              >
                <RotateCw size={15} />
                <span>결과 회수</span>
              </button>
              <button
                type="button"
                className="btn-secondary btn-danger"
                disabled={busy}
                onClick={() => onQueueAction('recover', true)}
                title="회수 불가능한 불확실(uncertain) 작업을 자동 재제출 없이 실패로 정리합니다"
              >
                <AlertTriangle size={15} />
                <span>불확실 정리</span>
              </button>
            </>
          ) : null}

          <button
            type="button"
            className="btn-secondary"
            disabled={busy || gcPreviewLoading}
            onClick={onPreviewGc ?? onRunGc}
            title="폐기된 후보 이미지, 고아 썸네일, 임시 컨택트 시트 정리 대상을 먼저 확인합니다"
          >
            <Trash2 size={15} />
            <span>{gcPreviewLoading ? '대상 확인 중...' : '임시 파일 정리'}</span>
          </button>

          <button type="button" className="icon-btn" aria-label="큐 드로어 닫기" onClick={onClose}>
            <X size={17} />
          </button>
        </div>
      </div>

      <div className="queue-drawer-summary num">
        <span>대기 {counts.queued}</span>
        <span>앵커 대기 {counts.waiting_anchor}</span>
        <span>실행 {counts.running + counts.submitting}</span>
        {counts.cancelling > 0 ? (
          <span className="tone-gold">결과 보존 중 {counts.cancelling}</span>
        ) : null}
        <span className="tone-ok">완료 {counts.completed}</span>
        {counts.failed > 0 ? <span className="tone-beni">실패 {counts.failed}</span> : null}
        {counts.uncertain > 0 ? (
          <span className="tone-warn">확인 필요 {counts.uncertain}</span>
        ) : null}
      </div>

      {gcPreview ? (
        <section className="queue-gc-confirm" aria-label="임시 파일 정리 확인">
          <div className="queue-gc-confirm-text num">
            <AlertTriangle size={14} className="tone-warn" />
            <span>
              정리 예정 · 폐기 후보 {gcPreview.removed_rejected_files}건, 썸네일{' '}
              {gcPreview.removed_orphan_thumbs}건, 시트 {gcPreview.removed_temp_sheets}건 (
              {Math.max(1, Math.round(gcPreview.freed_bytes / 1024))} KB) — 삭제된 폐기 후보는
              복원할 수 없어요.
            </span>
          </div>
          <div className="queue-gc-confirm-actions">
            {onCancelGc ? (
              <button
                type="button"
                className="btn-secondary btn-compact"
                disabled={busy}
                onClick={onCancelGc}
              >
                취소
              </button>
            ) : null}
            <button
              type="button"
              className="btn-secondary btn-danger btn-compact"
              disabled={busy}
              onClick={onRunGc}
            >
              정리 실행
            </button>
          </div>
        </section>
      ) : null}

      <div className="queue-jobs-wrap">
        {recent_jobs.length === 0 ? (
          <p className="queue-jobs-empty">최근 기록된 배치 작업이 없습니다.</p>
        ) : (
          <table className="queue-jobs-table">
            <thead>
              <tr>
                <th>슬롯</th>
                <th>백엔드</th>
                <th>상태</th>
                <th>시드</th>
                <th>세부 내용</th>
              </tr>
            </thead>
            <tbody>
              {recent_jobs.map((job) => (
                <tr key={job.id}>
                  <td>
                    <button
                      type="button"
                      className="table-slot-link"
                      onClick={() => onSelectSlot(job.slot_id)}
                    >
                      {job.slot_id}
                    </button>
                  </td>
                  <td className="tone-muted">{job.backend}</td>
                  <td className={jobStatusClass(job.status)}>{jobStatusLabel(job.status)}</td>
                  <td className="num tone-muted">{job.seed}</td>
                  <td className="queue-job-detail">
                    {job.error_message ? (
                      <span className="tone-warn">
                        {job.error_code ? `[${job.error_code}] ` : ''}
                        {job.error_message}
                      </span>
                    ) : job.remote_job_id ? (
                      <span className="tone-muted">remote {job.remote_job_id}</span>
                    ) : (
                      <span className="tone-muted">샘플 #{job.sample_index}</span>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>
    </section>
  );
}
