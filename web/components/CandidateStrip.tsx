import { History, RotateCcw } from 'lucide-react';
import { useEffect, useState } from 'react';
import { resolveThumbSrc } from '../client';
import type { StudioCandidateView, StudioSlotView } from '../types';

interface CandidateStripProps {
  slot: StudioSlotView;
  activeCandidate: StudioCandidateView | null;
  busy: boolean;
  stageOnClick?: boolean;
  onSelectCandidate: (candidateId: string) => void;
  onListRejected: () => Promise<StudioCandidateView[]>;
  onUnreject: (candidateId: string) => Promise<void>;
}

function revealActiveThumb(thumb: HTMLButtonElement | null) {
  if (thumb?.parentElement && thumb.parentElement.scrollWidth > thumb.parentElement.clientWidth) {
    thumb.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  }
}

export function CandidateStrip({
  slot,
  activeCandidate,
  busy,
  stageOnClick = false,
  onSelectCandidate,
  onListRejected,
  onUnreject,
}: CandidateStripProps) {
  const [rejectedOpen, setRejectedOpen] = useState(false);
  const [rejectedItems, setRejectedItems] = useState<StudioCandidateView[]>([]);
  const [loadingRejected, setLoadingRejected] = useState(false);
  const [rejectedError, setRejectedError] = useState<string | null>(null);
  const lockedId = slot.selection.state === 'locked' ? slot.selection.candidate_id : null;
  const stagedId = slot.selection.state === 'staged' ? slot.selection.candidate_id : null;
  useEffect(() => {
    if (!rejectedOpen) return;
    setRejectedError(null);
    if (slot.rejected_count === 0) {
      setLoadingRejected(false);
      setRejectedItems([]);
      return;
    }
    let alive = true;
    setLoadingRejected(true);
    void onListRejected()
      .then((list) => {
        if (alive) setRejectedItems(list);
      })
      .catch((err) => {
        if (alive) setRejectedError(String(err));
      })
      .finally(() => {
        if (alive) setLoadingRejected(false);
      });
    return () => {
      alive = false;
    };
  }, [rejectedOpen, slot.rejected_count, onListRejected]);

  return (
    <>
      <div className="filmstrip-bar">
        <div className="filmstrip" aria-label="후보 목록">
          {slot.candidates.length === 0 ? (
            <span className="filmstrip-empty">후보 없음</span>
          ) : (
            slot.candidates.map((cand) => {
              const thumbSrc = resolveThumbSrc(cand);
              const isActive = activeCandidate?.id === cand.id;
              const isCandLocked = lockedId === cand.id;
              const isCandStaged = stagedId === cand.id;
              const hasWarn = (cand.quality_hints?.length ?? 0) > 0;
              return (
                <button
                  key={cand.id}
                  type="button"
                  ref={isActive ? revealActiveThumb : undefined}
                  title={
                    lockedId || !stageOnClick ? `${cand.badge} 미리보기` : `${cand.badge} 가승인`
                  }
                  aria-pressed={isActive}
                  className={`film-thumb${isActive ? ' active' : ''}${isCandLocked ? ' is-locked' : isCandStaged ? ' is-staged' : ''}`}
                  onClick={() => onSelectCandidate(cand.id)}
                >
                  {thumbSrc ? <img src={thumbSrc} alt={`후보 ${cand.badge}`} /> : null}
                  <span className={`film-label num${hasWarn ? ' tone-warn' : ''}`}>
                    {cand.badge}
                    {isCandLocked
                      ? ' 잠금'
                      : isCandStaged
                        ? ' 가승인'
                        : hasWarn
                          ? ` ${cand.quality_hints?.[0]}`
                          : ''}
                  </span>
                </button>
              );
            })
          )}
        </div>

        {slot.rejected_count > 0 ? (
          <button
            type="button"
            className={`btn-secondary rejected-toggle-btn${rejectedOpen ? ' is-active' : ''}`}
            onClick={() => setRejectedOpen((prev) => !prev)}
          >
            <History size={14} />
            <span className="num">폐기됨 {slot.rejected_count}</span>
          </button>
        ) : null}
      </div>

      {rejectedOpen && slot.rejected_count > 0 ? (
        <div className="rejected-tray" aria-label="폐기된 후보 복원 트레이">
          {loadingRejected ? (
            <span className="tone-muted">폐기 후보를 불러오는 중...</span>
          ) : rejectedError ? (
            <span className="tone-beni">{rejectedError}</span>
          ) : rejectedItems.length === 0 ? (
            <span className="tone-muted">폐기된 후보가 없습니다.</span>
          ) : (
            rejectedItems.map((cand) => {
              const src = resolveThumbSrc(cand);
              return (
                <div key={cand.id} className="rejected-item">
                  {src ? <img src={src} alt={`폐기 후보 ${cand.seed}`} /> : null}
                  <div className="rejected-item-meta num">
                    <span>seed {cand.seed}</span>
                    <button
                      type="button"
                      className="bar-action"
                      disabled={busy}
                      onClick={() => void onUnreject(cand.id)}
                    >
                      <RotateCcw size={12} />
                      <span>복원</span>
                    </button>
                  </div>
                </div>
              );
            })
          )}
        </div>
      ) : null}
    </>
  );
}
