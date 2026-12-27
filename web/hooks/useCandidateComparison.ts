import { useMemo, useState } from 'react';
import { candidateHistory, indexCandidateLinks, slotSelectionCandidateId } from '../boardLogic';
import { resolveImageSrc } from '../client';
import type { StudioCandidateView, StudioSlotView } from '../types';

export function useCandidateComparison(
  slot: StudioSlotView,
  allSlots: StudioSlotView[] | undefined,
  active: StudioCandidateView | null,
) {
  const [reference, setReference] = useState<{ owner: string; id: string } | null>(null);
  const slots = useMemo(() => allSlots ?? [slot], [allSlots, slot]);
  const links = useMemo(() => indexCandidateLinks(slots), [slots]);
  const { choices, incomplete } = useMemo(() => {
    if (!active) return { choices: [], incomplete: false };
    const { ancestors, children, incomplete } = candidateHistory(links, active);
    const parents = ancestors.map((link, index) => {
      const original = !link.candidate.parent_candidate_id && link.candidate.generation_hop === 0;
      const label = original ? '원본' : index === 0 ? '직전 단계' : `${index + 1}단계 전`;
      return { ...link, label };
    });
    const lineage = [...parents, ...children.map((link) => ({ ...link, label: '파생본' }))];
    const seen = new Set([active.id, ...lineage.map((link) => link.candidate.id)]);
    const selected = slotSelectionCandidateId(slot);
    const others = slot.candidates
      .filter((c) => !c.rejected && !seen.has(c.id))
      .map((candidate) => ({
        slotId: slot.id,
        candidate,
        label:
          candidate.id === selected
            ? slot.selection.state === 'locked'
              ? '잠금'
              : '가승인'
            : '같은 슬롯',
      }))
      .sort((a, b) => Number(b.candidate.id === selected) - Number(a.candidate.id === selected));
    return { choices: [...lineage, ...others], incomplete };
  }, [links, active, slot]);

  const fallback = slot.ref_image_path ? null : (choices[0] ?? null);
  const compared =
    reference && reference.owner === active?.id
      ? (choices.find((link) => link.candidate.id === reference.id) ?? fallback)
      : fallback;
  const refSrc = resolveImageSrc(compared?.candidate.abs_path ?? slot.ref_image_path);
  const refTitle = compared?.label ?? 'REF 기준';
  const refLabel = compared ? `${compared.slotId} ${compared.candidate.badge}` : slot.ref_label;
  function choose(id: string) {
    if (active) setReference({ owner: active.id, id });
  }
  function swap() {
    if (active && compared) setReference({ owner: compared.candidate.id, id: active.id });
  }
  return { choices, compared, refSrc, refTitle, refLabel, incomplete, choose, swap };
}
