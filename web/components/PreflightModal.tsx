import { AlertTriangle, CheckCircle2, RefreshCw, X } from 'lucide-react';
import { useEffect, useRef } from 'react';
import type { PreflightSummary, ToastItem } from '../types';
import { ToastStack } from './ToastStack';

interface PreflightModalProps {
  workspaceName: string;
  loading: boolean;
  summary: PreflightSummary | null;
  onRerun: () => void;
  onClose: () => void;
  toasts?: ToastItem[];
  onDismissToast?: (id: string) => void;
}

export function PreflightModal({
  workspaceName,
  loading,
  summary,
  onRerun,
  onClose,
  toasts = [],
  onDismissToast,
}: PreflightModalProps) {
  const dialogRef = useRef<HTMLDialogElement | null>(null);

  useEffect(() => {
    const dialog = dialogRef.current;
    if (dialog && !dialog.open) {
      dialog.showModal();
    }
    return () => {
      if (dialog?.open) {
        dialog.close();
      }
    };
  }, []);

  const issues = summary?.preflight_issues ?? [];

  return (
    <dialog
      ref={dialogRef}
      className="modal-backdrop"
      aria-label="공방 사전 점검"
      onCancel={(event) => {
        event.preventDefault();
        onClose();
      }}
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) {
          onClose();
        }
      }}
    >
      <div className="export-modal">
        <header className="export-header">
          <div>
            <h2>공방 사전 점검 (Preflight)</h2>
            <p className="export-sub">
              {workspaceName} · 프로필·정적 @image·ComfyUI 노드/모델 실존 점검
            </p>
          </div>
          <button type="button" className="icon-btn" aria-label="닫기" onClick={onClose}>
            <X size={18} />
          </button>
        </header>

        <div className="export-body">
          {loading ? (
            <p className="export-note">프로필 참조 파일과 ComfyUI 설치 노드를 점검하고 있어요...</p>
          ) : summary ? (
            <>
              <div className="export-summary-line num">
                <span>전체 슬롯 {summary.total_slots}개</span>
                <span>미선정 예상 {summary.estimated_anlas_total} Anlas</span>
                <span className={issues.length === 0 ? 'tone-ok' : 'tone-warn'}>
                  진단 이슈 {issues.length}건
                </span>
              </div>

              {issues.length === 0 ? (
                <div className="preflight-ok-box">
                  <CheckCircle2 size={18} />
                  <span>모든 프로필·정적 참조 파일·ComfyUI 노드/모델 점검을 통과했어요.</span>
                </div>
              ) : (
                <ul className="export-list">
                  {issues.map((issue, idx) => (
                    <li
                      key={`${issue.code}-${issue.target}-${idx}`}
                      className="preflight-issue-row"
                    >
                      <div className="preflight-issue-head">
                        <AlertTriangle
                          size={14}
                          className={issue.severity === 'error' ? 'tone-beni' : 'tone-warn'}
                        />
                        <strong className="num">{issue.code}</strong>
                        <span className="tone-muted preflight-target">{issue.target}</span>
                      </div>
                      <p className="preflight-issue-msg">{issue.message}</p>
                    </li>
                  ))}
                </ul>
              )}
            </>
          ) : null}

          <div className="export-actions">
            <button type="button" className="btn-secondary" disabled={loading} onClick={onRerun}>
              <RefreshCw size={15} className={loading ? 'spin' : undefined} />
              다시 점검
            </button>
            <button type="button" className="btn-primary" onClick={onClose}>
              닫기
            </button>
          </div>
        </div>
      </div>
      {onDismissToast ? <ToastStack toasts={toasts} onDismiss={onDismissToast} /> : null}
    </dialog>
  );
}
