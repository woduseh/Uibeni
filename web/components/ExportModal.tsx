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
      return '캐시 스킵';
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

          <div className="export-options">
            <label className="switch-row">
              <input
                type="checkbox"
                checked={includeStaged}
                onChange={(event) => setIncludeStaged(event.target.checked)}
              />
              <span>가승인(staged) 슬롯도 함께 배포하기</span>
            </label>
            <label className="switch-row">
              <input
                type="checkbox"
                checked={force}
                onChange={(event) => setForce(event.target.checked)}
              />
              <span>증분 캐시 무시하고 모든 대상 다시 인코딩</span>
            </label>
            <label className="switch-row">
              <input
                type="checkbox"
                checked={pruneOrphans}
                onChange={(event) => setPruneOrphans(event.target.checked)}
              />
              <span>매니페스트에서 제거된 이전 배포 고아 파일 정리</span>
            </label>
          </div>

          <p className="export-note">
            변경이 없는 슬롯은 SQLite 배포 원장으로 즉시 건너뛰고, 새 이미지와 수정된 크롭만
            멀티코어 SIMD 리사이즈와 메타데이터 제거를 거쳐 배포합니다.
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
                  {report.dry_run ? '모의 결과' : '배포 완료'} {report.exported_count}장 (캐시 스킵{' '}
                  {report.unchanged_count ?? 0}, 미선정 {report.skipped_empty_count}, 가승인 스킵{' '}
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

              {(report.orphaned_outputs?.length ?? 0) > 0 ? (
                <p className="export-orphan-note num">
                  고아 파일 {report.orphaned_outputs?.length}건 감지
                  {(report.pruned_orphans?.length ?? 0) > 0
                    ? ` (${report.pruned_orphans?.length}건 정리 완료)`
                    : ' (고아 파일 정리 옵션으로 제거 가능)'}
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
