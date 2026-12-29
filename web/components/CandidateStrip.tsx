import { FolderOpen, History, ImagePlus, RotateCcw } from 'lucide-react';
import { useEffect, useState } from 'react';
import { resolveThumbSrc } from '../client';
import type {
  IngestCandidateOptions,
  IngestCanvasFit,
  StudioCandidateView,
  StudioSlotView,
} from '../types';

interface CandidateStripProps {
  slot: StudioSlotView;
  activeCandidate: StudioCandidateView | null;
  busy: boolean;
  stageOnClick?: boolean;
  onSelectCandidate: (candidateId: string) => void;
  onListRejected: () => Promise<StudioCandidateView[]>;
  onUnreject: (candidateId: string) => Promise<void>;
  onIngest?: (options: IngestCandidateOptions) => Promise<boolean>;
  onPickImageFile?: () => Promise<string | null>;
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
  onIngest,
  onPickImageFile,
}: CandidateStripProps) {
  const [rejectedOpen, setRejectedOpen] = useState(false);
  const [rejectedItems, setRejectedItems] = useState<StudioCandidateView[]>([]);
  const [loadingRejected, setLoadingRejected] = useState(false);
  const [rejectedError, setRejectedError] = useState<string | null>(null);
  const [ingestOpen, setIngestOpen] = useState(false);
  const [ingestPath, setIngestPath] = useState('');
  const [canvasFit, setCanvasFit] = useState<IngestCanvasFit>('cover');
  const [linkParent, setLinkParent] = useState(true);
  const [autoStageIngest, setAutoStageIngest] = useState(false);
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

  async function handleSubmitIngest(event: React.FormEvent) {
    event.preventDefault();
    if (!onIngest || !ingestPath.trim()) return;
    const ok = await onIngest({
      imagePath: ingestPath.trim(),
      parentCandidateId: linkParent && activeCandidate ? activeCandidate.id : null,
      canvasFit,
      backend: 'external',
      autoStage: autoStageIngest,
    });
    if (ok) {
      setIngestPath('');
      setIngestOpen(false);
    }
  }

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

        <div className="filmstrip-bar-actions">
          {onIngest ? (
            <button
              type="button"
              className={`btn-secondary rejected-toggle-btn${ingestOpen ? ' is-active' : ''}`}
              title="외부에서 보정·제작한 이미지를 이 슬롯의 후보로 편입합니다"
              onClick={() => {
                setIngestOpen((prev) => {
                  const next = !prev;
                  if (next) setRejectedOpen(false);
                  return next;
                });
              }}
            >
              <ImagePlus size={14} />
              <span>이미지 가져오기</span>
            </button>
          ) : null}

          {slot.rejected_count > 0 ? (
            <button
              type="button"
              className={`btn-secondary rejected-toggle-btn${rejectedOpen ? ' is-active' : ''}`}
              onClick={() => {
                setRejectedOpen((prev) => {
                  const next = !prev;
                  if (next) setIngestOpen(false);
                  return next;
                });
              }}
            >
              <History size={14} />
              <span className="num">폐기됨 {slot.rejected_count}</span>
            </button>
          ) : null}
        </div>
      </div>

      {ingestOpen && onIngest ? (
        <form
          className="ingest-tray"
          aria-label="외부 이미지 후보 편입"
          onSubmit={(e) => void handleSubmitIngest(e)}
        >
          <div className="inline-path-row ingest-path-input">
            <input
              type="text"
              aria-label="편입할 외부 이미지 경로"
              placeholder="편입할 PNG·WebP·JPEG 파일 경로"
              disabled={busy}
              value={ingestPath}
              onChange={(event) => setIngestPath(event.target.value)}
            />
            {onPickImageFile ? (
              <button
                type="button"
                className="bar-action"
                disabled={busy}
                onClick={async () => {
                  const picked = await onPickImageFile();
                  if (picked) setIngestPath(picked);
                }}
              >
                <FolderOpen size={13} />
                <span>파일 선택</span>
              </button>
            ) : null}
          </div>

          <div className="ingest-tray-controls">
            <select
              aria-label="캔버스 맞춤 정책"
              disabled={busy}
              value={canvasFit}
              onChange={(event) => setCanvasFit(event.target.value as IngestCanvasFit)}
            >
              <option value="cover">기준 캔버스 채움 (cover)</option>
              <option value="contain">여백 맞춤 (contain)</option>
              <option value="none">원본 크기 유지 (none)</option>
              <option value="stretch">강제 비율 맞춤 (stretch)</option>
            </select>

            {activeCandidate ? (
              <label className="anchor-toggle">
                <input
                  type="checkbox"
                  disabled={busy}
                  checked={linkParent}
                  onChange={(event) => setLinkParent(event.target.checked)}
                />
                <span>{activeCandidate.badge}를 원본 부모로 연결</span>
              </label>
            ) : null}

            <label className="anchor-toggle">
              <input
                type="checkbox"
                disabled={busy || Boolean(lockedId)}
                checked={autoStageIngest && !lockedId}
                onChange={(event) => setAutoStageIngest(event.target.checked)}
              />
              <span>편입 후 가승인</span>
            </label>

            <button
              type="submit"
              className="btn-primary btn-compact"
              disabled={busy || !ingestPath.trim()}
            >
              후보로 편입
            </button>
          </div>
        </form>
      ) : null}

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
