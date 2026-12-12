import { Check, Copy, Download, FileCheck2, X } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import type { ExportReport, ToastItem } from '../types';
import { ToastStack } from './ToastStack';

interface ExportModalProps {
  workspaceName: string;
  targetBotDir: string | null;
  lockedSlots: number;
  stagedSlots: number;
  busy: boolean;
  report: ExportReport | null;
  onClearReport: () => void;
  onRunExport: (
    includeStaged: boolean,
    dryRun: boolean,
    force: boolean,
    pruneOrphans: boolean,
  ) => Promise<void>;
  onClose: () => void;
  toasts?: ToastItem[];
  onDismissToast?: (id: string) => void;
}

function statusLabel(status?: string): string {
  switch (status) {
    case 'added':
      return '신규';
    case 'updated':
      return '갱신';
    case 'unchanged':
      return '변경 없음';
    default:
      return '배포';
  }
}

export function ExportModal({
  workspaceName,
  targetBotDir,
  lockedSlots,
  stagedSlots,
  busy,
  report,
  onClearReport,
  onRunExport,
  onClose,
  toasts = [],
  onDismissToast,
}: ExportModalProps) {
  const [includeStaged, setIncludeStaged] = useState(false);
  const [force, setForce] = useState(false);
  const [pruneOrphans, setPruneOrphans] = useState(false);
  const [copiedMode, setCopiedMode] = useState<'none' | 'lorebook' | 'json'>('none');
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

  async function handleCopy(mode: 'lorebook' | 'json') {
    if (!report) return;
    const text =
      mode === 'lorebook'
        ? (report.catalog.uifumi_lorebook_block ?? '')
        : JSON.stringify(report.catalog, null, 2);
    if (!text) return;
    await navigator.clipboard.writeText(text);
    setCopiedMode(mode);
    window.setTimeout(() => setCopiedMode('none'), 1800);
  }

  return (
    <dialog
      ref={dialogRef}
      className="modal-backdrop"
      aria-label="봇 에셋 WebP 배포"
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
            <h2>에셋 WebP 증분 배포</h2>
            <p className="export-sub">
              {workspaceName} · 대상 {targetBotDir ?? '미설정'}
            </p>
          </div>
          <button type="button" className="icon-btn" aria-label="닫기" onClick={onClose}>
            <X size={18} />
          </button>
        </header>

        <div className="export-body">
          <div className="export-summary-line num">
            <span>최종 잠금 {lockedSlots}개</span>
            <span>AI 가승인 {stagedSlots}개</span>
          </div>

          <div className="export-options" onChange={onClearReport}>
            <label className="switch-row">
              <input
                type="checkbox"
                disabled={busy}
                checked={includeStaged}
                onChange={(event) => setIncludeStaged(event.target.checked)}
              />
              <span>가승인(staged) 슬롯도 함께 배포하기</span>
            </label>
            <label className="switch-row">
              <input
                type="checkbox"
                disabled={busy}
                checked={force}
                onChange={(event) => setForce(event.target.checked)}
              />
              <span>변경이 없는 이미지도 다시 인코딩</span>
            </label>
            <label className="switch-row">
              <input
                type="checkbox"
                disabled={busy}
                checked={pruneOrphans}
                onChange={(event) => setPruneOrphans(event.target.checked)}
              />
              <span>매니페스트에서 빠진 이전 배포 파일 정리</span>
            </label>
          </div>

          <p className="export-note">
            기본적으로 새 이미지와 변경된 슬롯만 처리해요. 다시 인코딩하거나 정리할 때도 외부에서
            수정한 파일은 보호해요.
          </p>

          <div className="export-actions">
            <button
              type="button"
              className="btn-secondary"
              disabled={busy}
              onClick={() => void onRunExport(includeStaged, true, force, pruneOrphans)}
            >
              <FileCheck2 size={15} />
              모의 실행
            </button>
            <button
              type="button"
              className="btn-primary"
              disabled={busy}
              onClick={() => void onRunExport(includeStaged, false, force, pruneOrphans)}
            >
              <Download size={15} />
              {busy ? '배포 처리 중...' : '봇 폴더로 WebP 배포'}
            </button>
          </div>

          {report ? (
            <section className="export-report">
              <div className="export-report-top">
                <strong className="num">
                  {report.dry_run ? '모의 결과' : '배포 완료'} {report.exported_count}장 (변경 없음{' '}
                  {report.unchanged_count ?? 0}, 미선정 {report.skipped_empty_count}, 가승인 제외{' '}
                  {report.skipped_staged_count})
                </strong>
                <div className="export-copy-pair">
                  {report.catalog.uifumi_lorebook_block ? (
                    <button
                      type="button"
                      className="btn-secondary"
                      onClick={() => void handleCopy('lorebook')}
                    >
                      {copiedMode === 'lorebook' ? <Check size={15} /> : <Copy size={15} />}
                      {copiedMode === 'lorebook' ? '로어북 복사됨' : '로어북 블록 복사'}
                    </button>
                  ) : null}
                  <button
                    type="button"
                    className="btn-secondary"
                    onClick={() => void handleCopy('json')}
                  >
                    {copiedMode === 'json' ? <Check size={15} /> : <Copy size={15} />}
                    {copiedMode === 'json' ? 'JSON 복사됨' : '카탈로그 JSON'}
                  </button>
                </div>
              </div>

              {report.warnings?.length ? (
                <ul className="export-warnings" aria-label="배포 경고">
                  {report.warnings.map((warning) => (
                    <li key={warning}>{warning}</li>
                  ))}
                </ul>
              ) : null}

              {(report.orphaned_outputs?.length ?? 0) > 0 ? (
                <p className="export-orphan-note num">
                  이전 배포 파일 {report.orphaned_outputs?.length}건이 매니페스트에서 빠졌어요.
                  {(report.pruned_orphans?.length ?? 0) > 0
                    ? ` (${report.pruned_orphans?.length}건 정리 완료)`
                    : ''}
                </p>
              ) : null}

              {report.lockfile_path && !report.dry_run ? (
                <p className="export-note">
                  재현용 락파일 <code>uibeni.lock.yaml</code>이 공방 루트에 기록되었어요.
                </p>
              ) : null}

              {report.items.length === 0 ? (
                <p className="export-empty">조건에 맞는 배포 대상 슬롯이 없습니다.</p>
              ) : (
                <ul className="export-list">
                  {report.items.map((item) => (
                    <li key={item.slot_id} className="export-list-row">
                      <span>{item.output_rel_path}</span>
                      <span className="num tone-muted">
                        {statusLabel(item.status)} · {item.width}×{item.height} ·{' '}
                        {Math.max(1, Math.round(item.bytes / 1024))} KB
                      </span>
                    </li>
                  ))}
                </ul>
              )}
            </section>
          ) : null}
        </div>
      </div>
      {onDismissToast ? <ToastStack toasts={toasts} onDismiss={onDismissToast} /> : null}
    </dialog>
  );
}
