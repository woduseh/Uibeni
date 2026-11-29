import {
  ChevronLeft,
  ChevronRight,
  Crop,
  Lock,
  LockOpen,
  RefreshCw,
  SplitSquareHorizontal,
  Trash2,
  X,
} from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { resolveImageSrc } from '../api';
import type { CropRect, StudioCandidateView, StudioSlotView } from '../types';
import { CropEditor } from './CropEditor';

interface LightboxModalProps {
  slot: StudioSlotView;
  slotIndex: number;
  totalFiltered: number;
  activeCandidateId: string | null;
  busy: boolean;
  maxAnlas: number;
  onSelectCandidate: (candidateId: string) => void;
  onLock: (candidateId: string) => void;
  onUnlock: () => void;
  onReroll: () => void;
  onReject: (candidateId: string) => void;
  onSaveCrop: (crop: CropRect | null) => Promise<void>;
  onNavigate: (delta: -1 | 1) => void;
  onClose: () => void;
}

export function LightboxModal({
  slot,
  slotIndex,
  totalFiltered,
  activeCandidateId,
  busy,
  maxAnlas,
  onSelectCandidate,
  onLock,
  onUnlock,
  onReroll,
  onReject,
  onSaveCrop,
  onNavigate,
  onClose,
}: LightboxModalProps) {
  const [mode, setMode] = useState<'compare' | 'crop'>('compare');
  const shellRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    shellRef.current?.focus();
  }, []);

  const activeCandidate: StudioCandidateView | null =
    slot.candidates.find((c) => c.id === activeCandidateId) ?? slot.candidates[0] ?? null;
  const activeSrc = activeCandidate ? resolveImageSrc(activeCandidate.abs_path) : null;
  const refSrc = resolveImageSrc(slot.ref_image_path);

  const isLocked = slot.selection.state === 'locked';
  const lockedId = slot.selection.state === 'locked' ? slot.selection.candidate_id : null;
  const stagedId = slot.selection.state === 'staged' ? slot.selection.candidate_id : null;

  return (
    <dialog
      open
      className="modal-backdrop"
      aria-label={`${slot.id} 검수 라이트박스`}
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) {
          onClose();
        }
      }}
    >
      <div ref={shellRef} className="lightbox-shell" tabIndex={-1}>
        <header className="lightbox-header">
          <div className="lightbox-title-group">
            <h2>{slot.id}</h2>
            <span className="lightbox-meta num">
              {slotIndex + 1} / {totalFiltered} · {slot.output_rel_path}
              {slot.estimated_anlas > 0 ? ` · 예상 ${slot.estimated_anlas} Anlas` : ' · 무료 생성'}
            </span>
          </div>

          <div className="lightbox-header-controls">
            <div className="segmented-control" role="tablist" aria-label="라이트박스 보기 모드">
              <button
                type="button"
                role="tab"
                aria-selected={mode === 'compare'}
                className={mode === 'compare' ? 'seg-item active' : 'seg-item'}
                onClick={() => setMode('compare')}
              >
                <SplitSquareHorizontal size={15} />
                나란히 비교
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={mode === 'crop'}
                disabled={!activeCandidate}
                className={mode === 'crop' ? 'seg-item active' : 'seg-item'}
                onClick={() => setMode('crop')}
              >
                <Crop size={15} />
                크롭 프레이밍
              </button>
            </div>

            <div className="nav-pair">
              <button
                type="button"
                className="icon-btn"
                aria-label="이전 슬롯"
                disabled={totalFiltered <= 1}
                onClick={() => onNavigate(-1)}
              >
                <ChevronLeft size={18} />
              </button>
              <button
                type="button"
                className="icon-btn"
                aria-label="다음 슬롯"
                disabled={totalFiltered <= 1}
                onClick={() => onNavigate(1)}
              >
                <ChevronRight size={18} />
              </button>
            </div>

            <button type="button" className="icon-btn" aria-label="닫기" onClick={onClose}>
              <X size={18} />
            </button>
          </div>
        </header>

        <div className="lightbox-body">
          {mode === 'crop' && activeCandidate && activeSrc ? (
            <CropEditor
              key={activeCandidate.id}
              imageSrc={activeSrc}
              imageWidth={activeCandidate.width}
              imageHeight={activeCandidate.height}
              initialCrop={slot.crop}
              saving={busy}
              onSave={onSaveCrop}
            />
          ) : (
            <div className="compare-stage">
              <section className="compare-pane compare-ref">
                <div className="pane-caption">
                  <span className="pane-title-anchor">REF 기준</span>
                  <span className="pane-sub">
                    {slot.ref_label
                      ? slot.ref_label
                      : slot.is_anchor
                        ? '최상위 기준 앵커'
                        : '참조 이미지 없음'}
                  </span>
                </div>
                <div className="pane-frame">
                  {refSrc ? (
                    <img src={refSrc} alt={`기준 이미지 ${slot.ref_label ?? ''}`} />
                  ) : (
                    <div className="pane-empty">
                      {slot.is_anchor
                        ? '이 슬롯이 파생 감정들의 기준 앵커가 됩니다.'
                        : '연결된 REF 앵커가 아직 확정되지 않았습니다.'}
                    </div>
                  )}
                </div>
              </section>

              <section className="compare-pane compare-candidate">
                <div className="pane-caption">
                  <span>
                    {activeCandidate ? `후보 ${activeCandidate.badge}` : '생성된 후보 없음'}
                  </span>
                  <span className="pane-sub num">
                    {activeCandidate
                      ? `${activeCandidate.width}×${activeCandidate.height} · seed ${activeCandidate.seed}`
                      : 'R 키를 눌러 후보를 생성해 보세요'}
                  </span>
                </div>
                <div className="pane-frame">
                  {activeSrc ? (
                    <img src={activeSrc} alt={`${slot.id} 후보 ${activeCandidate?.badge ?? ''}`} />
                  ) : (
                    <div className="pane-empty">아직 이 슬롯에 생성된 후보 이미지가 없어요.</div>
                  )}
                </div>
              </section>
            </div>
          )}
        </div>

        <footer className="lightbox-footer">
          <div className="filmstrip" aria-label="후보 목록">
            {slot.candidates.length === 0 ? (
              <span className="filmstrip-empty">후보 없음</span>
            ) : (
              slot.candidates.map((cand) => {
                const src = resolveImageSrc(cand.abs_path);
                const isActive = activeCandidate?.id === cand.id;
                const isCandLocked = lockedId === cand.id;
                const isCandStaged = stagedId === cand.id;
                return (
                  <button
                    key={cand.id}
                    type="button"
                    aria-pressed={isActive}
                    className={`film-thumb${isActive ? ' active' : ''}${isCandLocked ? ' is-locked' : isCandStaged ? ' is-staged' : ''}`}
                    onClick={() => onSelectCandidate(cand.id)}
                  >
                    {src ? <img src={src} alt={`후보 ${cand.badge}`} /> : null}
                    <span className="film-label num">
                      {cand.badge}
                      {isCandLocked ? ' 잠금' : isCandStaged ? ' 가승인' : ''}
                    </span>
                  </button>
                );
              })
            )}
          </div>

          <div className="lightbox-actions">
            <span className="shortcut-legend">
              단축키: 1~4 후보 선택 · Enter 잠금 · U 해제 · R 리롤 · X 폐기 · ←/→ 이동
            </span>
            <div className="action-buttons">
              {activeCandidate && !isLocked ? (
                <button
                  type="button"
                  className="btn-secondary"
                  disabled={busy}
                  onClick={() => onReject(activeCandidate.id)}
                >
                  <Trash2 size={15} />
                  후보 폐기
                </button>
              ) : null}

              <button
                type="button"
                className="btn-secondary"
                disabled={busy || isLocked}
                title={
                  isLocked
                    ? '잠긴 슬롯은 먼저 잠금을 해제해야 리롤할 수 있습니다.'
                    : `현재 Anlas 상한: ${maxAnlas}`
                }
                onClick={onReroll}
              >
                <RefreshCw size={15} />
                리롤 (R)
              </button>

              {isLocked ? (
                <button type="button" className="btn-secondary" disabled={busy} onClick={onUnlock}>
                  <LockOpen size={15} />
                  잠금 해제 (U)
                </button>
              ) : null}

              {activeCandidate ? (
                <button
                  type="button"
                  className="btn-primary"
                  disabled={busy || (isLocked && lockedId === activeCandidate.id)}
                  onClick={() => onLock(activeCandidate.id)}
                >
                  <Lock size={15} />
                  {isLocked && lockedId === activeCandidate.id
                    ? '최종 잠금됨'
                    : '최종 잠금 (Enter)'}
                </button>
              ) : null}
            </div>
          </div>
        </footer>
      </div>
    </dialog>
  );
}
