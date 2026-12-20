import { AlertTriangle, RefreshCw } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { computeRecipeDiff } from '../boardLogic';
import type {
  ExplainedSlotSpec,
  JobParamsOverride,
  RerollOptions,
  StudioCandidateView,
  StudioSlotView,
} from '../types';

type InspectorTab = 'recipe' | 'prompt';

interface LightboxInspectorProps {
  slot: StudioSlotView;
  activeCandidate: StudioCandidateView | null;
  inspectorOpen: boolean;
  onExplainSlot?: (slotId: string) => Promise<ExplainedSlotSpec | null>;
  maxAnlas: number;
  busy: boolean;
  onReroll: (options?: Partial<RerollOptions>) => void;
}

export function LightboxInspector({
  slot,
  activeCandidate,
  inspectorOpen,
  onExplainSlot,
  maxAnlas,
  busy,
  onReroll,
}: LightboxInspectorProps) {
  const isLocked = slot.selection.state === 'locked';
  const [inspectorTab, setInspectorTab] = useState<InspectorTab>('recipe');
  const [diffCandidateId, setDiffCandidateId] = useState<string>('');
  const [onlyDiffs, setOnlyDiffs] = useState(false);
  const [explainedSlot, setExplainedSlot] = useState<ExplainedSlotSpec | null>(null);
  const [loadingExplain, setLoadingExplain] = useState(false);
  const [explainError, setExplainError] = useState<string | null>(null);

  const [lockSeed, setLockSeed] = useState(true);
  const [overridePrimary, setOverridePrimary] = useState('');
  const [overrideSecondary, setOverrideSecondary] = useState('');

  const lastSlot = useRef(slot.id);
  useEffect(() => {
    if (lastSlot.current === slot.id) return;
    lastSlot.current = slot.id;
    setDiffCandidateId('');
    setOverridePrimary('');
    setOverrideSecondary('');
    setExplainedSlot(null);
    setExplainError(null);
  }, [slot.id]);

  useEffect(() => {
    if (!inspectorOpen || inspectorTab !== 'prompt' || !onExplainSlot) return;
    let alive = true;
    setLoadingExplain(true);
    setExplainError(null);
    void onExplainSlot(slot.id)
      .then((spec) => {
        if (alive) setExplainedSlot(spec);
      })
      .catch((err) => {
        if (alive) setExplainError(String(err));
      })
      .finally(() => {
        if (alive) setLoadingExplain(false);
      });
    return () => {
      alive = false;
    };
  }, [inspectorOpen, inspectorTab, slot.id, onExplainSlot]);

  const otherCandidates = useMemo(
    () => slot.candidates.filter((c) => c.id !== activeCandidate?.id),
    [slot.candidates, activeCandidate?.id],
  );
  const diffTarget = useMemo(
    () => otherCandidates.find((c) => c.id === diffCandidateId) ?? null,
    [otherCandidates, diffCandidateId],
  );
  const recipeRows = useMemo(() => {
    if (!inspectorOpen || inspectorTab !== 'recipe' || !activeCandidate) return [];
    const rows = computeRecipeDiff(activeCandidate, diffTarget);
    return diffTarget && onlyDiffs ? rows.filter((r) => r.changed) : rows;
  }, [activeCandidate, diffTarget, onlyDiffs, inspectorOpen, inspectorTab]);

  const isComfyBackend = (activeCandidate?.backend ?? '').toLowerCase() === 'comfyui';

  function handleSubmitVariantReroll(event: React.FormEvent) {
    event.preventDefault();
    const paramsOverride: JobParamsOverride = {};
    const p1 = overridePrimary.trim() ? Number(overridePrimary) : Number.NaN;
    const p2 = overrideSecondary.trim() ? Number(overrideSecondary) : Number.NaN;
    if (isComfyBackend) {
      if (Number.isFinite(p1)) paramsOverride.cfg = p1;
      if (Number.isFinite(p2)) paramsOverride.denoise = p2;
    } else {
      if (Number.isFinite(p1)) paramsOverride.scale = p1;
      if (Number.isFinite(p2)) paramsOverride.strength = p2;
    }
    const hasOverride = Object.keys(paramsOverride).length > 0;
    onReroll({
      samplesPerSlot: 1,
      maxAnlas,
      seed: lockSeed && activeCandidate ? activeCandidate.seed : null,
      paramsOverride: hasOverride ? paramsOverride : null,
    });
  }

  if (!inspectorOpen) return null;
  return (
    <aside className="lightbox-inspector" aria-label="레시피 및 프롬프트 진단 패널">
      <div className="segmented-control inspector-tabs" role="tablist" aria-label="인스펙터 탭">
        <button
          type="button"
          role="tab"
          aria-selected={inspectorTab === 'recipe'}
          className={inspectorTab === 'recipe' ? 'seg-item active' : 'seg-item'}
          onClick={() => setInspectorTab('recipe')}
        >
          레시피 · 변형
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={inspectorTab === 'prompt'}
          className={inspectorTab === 'prompt' ? 'seg-item active' : 'seg-item'}
          onClick={() => setInspectorTab('prompt')}
        >
          프롬프트 · 린트
        </button>
      </div>

      {inspectorTab === 'prompt' ? (
        <div className="inspector-section">
          <h3>컴파일된 프롬프트 · 진단</h3>
          {loadingExplain ? (
            <p className="tone-muted">슬롯 프롬프트를 컴파일하고 있어요...</p>
          ) : explainError ? (
            <p className="tone-beni">{explainError}</p>
          ) : explainedSlot ? (
            <div className="prompt-explain-stack">
              <div className="prompt-meta-line num tone-muted">
                <span>프로필: {explainedSlot.profile ?? '없음'}</span>
                <span>예상 {explainedSlot.estimated_anlas}A</span>
              </div>

              {explainedSlot.lint_warnings && explainedSlot.lint_warnings.length > 0 ? (
                <div className="prompt-lint-box">
                  <div className="prompt-block-label tone-warn">
                    <AlertTriangle size={13} />
                    <span>린트 경고 ({explainedSlot.lint_warnings.length}건)</span>
                  </div>
                  <ul className="prompt-lint-list">
                    {explainedSlot.lint_warnings.map((w, idx) => (
                      <li key={`${w.scope}-${w.tag}-${idx}`}>
                        <strong>{w.tag}</strong> ({w.code}): {w.message}
                        {w.suggestions && w.suggestions.length > 0
                          ? ` → ${w.suggestions.join(', ')}`
                          : ''}
                      </li>
                    ))}
                  </ul>
                </div>
              ) : (
                <p className="tone-ok prompt-clean-note">태그 린트 경고가 없어요.</p>
              )}

              {explainedSlot.compiled?.backend === 'novelai' ? (
                <>
                  <div className="prompt-block">
                    <span className="prompt-block-label">
                      Base Caption ({explainedSlot.compiled.effective_model},{' '}
                      {explainedSlot.compiled.width}×{explainedSlot.compiled.height},{' '}
                      {explainedSlot.compiled.effective_steps} steps)
                    </span>
                    <pre className="prompt-pre">{explainedSlot.compiled.base_caption}</pre>
                  </div>
                  {explainedSlot.compiled.characters?.map((ch, idx) => (
                    <div key={`char-${idx}`} className="prompt-block">
                      <span className="prompt-block-label">
                        Character #{idx + 1}
                        {ch.position ? ` (${ch.position.x}, ${ch.position.y})` : ''}
                      </span>
                      <pre className="prompt-pre">{ch.prompt}</pre>
                      {ch.negative_prompt ? (
                        <pre className="prompt-pre is-neg">{ch.negative_prompt}</pre>
                      ) : null}
                    </div>
                  ))}
                  {explainedSlot.compiled.negative_prompt ? (
                    <div className="prompt-block">
                      <span className="prompt-block-label">Negative Prompt</span>
                      <pre className="prompt-pre is-neg">
                        {explainedSlot.compiled.negative_prompt}
                      </pre>
                    </div>
                  ) : null}
                </>
              ) : explainedSlot.compiled?.backend === 'comfyui' ? (
                <div className="prompt-block">
                  <span className="prompt-block-label">
                    ComfyUI ({explainedSlot.compiled.workflow_rel_path})
                  </span>
                  <dl className="recipe-list">
                    {explainedSlot.compiled.bindings.map((b, idx) => (
                      <div key={`${b.node_id}-${b.field}-${idx}`} className="recipe-row">
                        <dt>
                          {b.node_id}.{b.field} ({b.kind})
                        </dt>
                        <dd className="num">
                          {typeof b.value === 'string' ? b.value : JSON.stringify(b.value)}
                        </dd>
                      </div>
                    ))}
                  </dl>
                </div>
              ) : (
                <p className="tone-muted">컴파일된 백엔드 스펙이 없어요.</p>
              )}
            </div>
          ) : (
            <p className="tone-muted">프롬프트 진단을 불러올 수 없어요.</p>
          )}
        </div>
      ) : (
        <>
          <div className="inspector-section">
            <div className="inspector-head">
              <h3>레시피 · 파라미터 비교</h3>
              {otherCandidates.length > 0 ? (
                <select
                  aria-label="비교할 후보 선택"
                  value={diffCandidateId}
                  onChange={(e) => setDiffCandidateId(e.target.value)}
                >
                  <option value="">현재 후보만</option>
                  {otherCandidates.map((c) => (
                    <option key={c.id} value={c.id}>
                      vs {c.badge} ({c.seed})
                    </option>
                  ))}
                </select>
              ) : null}
            </div>

            {diffTarget ? (
              <label className="switch-row">
                <input
                  type="checkbox"
                  checked={onlyDiffs}
                  onChange={(e) => setOnlyDiffs(e.target.checked)}
                />
                <span>달라진 항목만 보기</span>
              </label>
            ) : null}

            {activeCandidate ? (
              <dl className="recipe-list">
                {recipeRows.map((row) => (
                  <div key={row.key} className={`recipe-row${row.changed ? ' is-changed' : ''}`}>
                    <dt>{row.key}</dt>
                    <dd className="num">
                      <span>{row.left}</span>
                      {diffTarget && row.changed ? (
                        <span className="recipe-diff-other">vs {row.right}</span>
                      ) : null}
                    </dd>
                  </div>
                ))}
              </dl>
            ) : (
              <p className="tone-muted">표시할 후보 레시피가 없습니다.</p>
            )}
          </div>

          {activeCandidate && !isLocked ? (
            <form className="inspector-section variant-form" onSubmit={handleSubmitVariantReroll}>
              <h3>시드 고정 · 변형 리롤</h3>
              <label className="switch-row">
                <input
                  type="checkbox"
                  checked={lockSeed}
                  onChange={(e) => setLockSeed(e.target.checked)}
                />
                <span className="num">시드 고정 ({activeCandidate.seed})</span>
              </label>
              <div className="variant-grid">
                <label className="field-stack">
                  <span>{isComfyBackend ? 'CFG (선택)' : 'Scale (선택)'}</span>
                  <input
                    type="number"
                    step="0.1"
                    min={0}
                    max={isComfyBackend ? 30 : 10}
                    placeholder={isComfyBackend ? '예: 5.5' : '예: 5.2'}
                    value={overridePrimary}
                    onChange={(e) => setOverridePrimary(e.target.value)}
                  />
                </label>
                <label className="field-stack">
                  <span>{isComfyBackend ? 'Denoise (선택)' : 'Strength (선택)'}</span>
                  <input
                    type="number"
                    step="0.02"
                    min={0.01}
                    max={isComfyBackend ? 1 : 0.99}
                    placeholder={isComfyBackend ? '예: 0.55' : '예: 0.60'}
                    value={overrideSecondary}
                    onChange={(e) => setOverrideSecondary(e.target.value)}
                  />
                </label>
              </div>
              <button type="submit" className="btn-secondary" disabled={busy}>
                <RefreshCw size={14} />
                <span>이 설정으로 1장 리롤</span>
              </button>
            </form>
          ) : null}
        </>
      )}
    </aside>
  );
}
