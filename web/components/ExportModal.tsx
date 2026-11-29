import { Check, Copy, Download, FileCheck2, X } from 'lucide-react';
import { useState } from 'react';
import type { ExportReport } from '../types';

interface ExportModalProps {
  workspaceName: string;
  targetBotDir: string | null;
  lockedSlots: number;
  stagedSlots: number;
  busy: boolean;
  report: ExportReport | null;
  onRunExport: (includeStaged: boolean, dryRun: boolean) => Promise<void>;
  onClose: () => void;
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
}: ExportModalProps) {
  const [includeStaged, setIncludeStaged] = useState(false);
  const [copied, setCopied] = useState(false);

  async function handleCopyCatalog() {
    if (!report) return;
    await navigator.clipboard.writeText(JSON.stringify(report.catalog, null, 2));
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1800);
  }

  return (
    <dialog
      open
      className="modal-backdrop"
      aria-label="봇 에셋 WebP 배포"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) {
          onClose();
        }
      }}
    >
      <div className="export-modal">
        <header className="export-header">
          <div>
            <h2>에셋 WebP 배포</h2>
            <p className="export-sub">
              {workspaceName} · 대상 폴더: {targetBotDir ?? '미설정'}
            </p>
          </div>
          <button type="button" className="icon-btn" aria-label="닫기" onClick={onClose}>
            <X size={18} />
          </button>
        </header>

        <div className="export-body">
          <div className="export-summary-line num">
            <span>최종 잠금 슬롯 {lockedSlots}개</span>
            <span>AI 가승인 슬롯 {stagedSlots}개</span>
          </div>

          <label className="switch-row">
            <input
              type="checkbox"
              checked={includeStaged}
              onChange={(event) => setIncludeStaged(event.target.checked)}
            />
            <span>가승인(staged) 슬롯도 함께 배포하기 (기본은 잠금 슬롯만 배포)</span>
          </label>

          <p className="export-note">
            배포 시 설정된 프레이밍 크롭과 최대 해상도를 적용하고, 생성 프롬프트·워크플로
            메타데이터를 완전히 제거한 뒤 손실/무손실 WebP(아이콘은 PNG)로 타겟 봇 assets/ 폴더에만
            기록합니다.
          </p>

          <div className="export-actions">
            <button
              type="button"
              className="btn-secondary"
              disabled={busy}
              onClick={() => void onRunExport(includeStaged, true)}
            >
              <FileCheck2 size={15} />
              모의 실행
            </button>
            <button
              type="button"
              className="btn-primary"
              disabled={busy}
              onClick={() => void onRunExport(includeStaged, false)}
            >
              <Download size={15} />
              {busy ? '배포 처리 중...' : '봇 폴더로 WebP 배포'}
            </button>
          </div>

          {report ? (
            <section className="export-report">
              <div className="export-report-top">
                <strong className="num">
                  {report.dry_run ? '모의 실행 결과' : '배포 완료'}: {report.exported_count}장
                  (미선정 스킵 {report.skipped_empty_count}, 가승인 스킵{' '}
                  {report.skipped_staged_count})
                </strong>
                <button
                  type="button"
                  className="btn-secondary"
                  onClick={() => void handleCopyCatalog()}
                >
                  {copied ? <Check size={15} /> : <Copy size={15} />}
                  {copied ? '복사됨' : '카탈로그 JSON 복사'}
                </button>
              </div>
              {report.items.length === 0 ? (
                <p className="export-empty">조건에 맞는 배포 대상 슬롯이 없습니다.</p>
              ) : (
                <ul className="export-list">
                  {report.items.map((item) => (
                    <li key={item.slot_id} className="export-list-row">
                      <span>{item.output_rel_path}</span>
                      <span className="num">
                        {item.width}×{item.height} · {Math.max(1, Math.round(item.bytes / 1024))} KB
                      </span>
                    </li>
                  ))}
                </ul>
              )}
            </section>
          ) : null}
        </div>
      </div>
    </dialog>
  );
}
