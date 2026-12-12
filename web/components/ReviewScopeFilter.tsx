import { useMemo } from 'react';
import { lacksAnchorRecord } from '../boardLogic';
import type { ReviewScope, StudioSlotView } from '../types';

export const PUBLISH_LABELS = {
  changed: '배포 후 변경',
  unpublished: '배포 기록 없음',
  current: '배포 기록과 일치',
  unknown: '기록 확인 불가',
} as const;

export function ReviewScopeFilter({
  slots,
  scope,
  onChange,
}: {
  slots: StudioSlotView[];
  scope: ReviewScope;
  onChange: (scope: ReviewScope) => void;
}) {
  const { counts, anchors, changedRefs, unknownRefs } = useMemo(() => {
    const counts = new Map<string, number>();
    const anchors = new Map<string, number>();
    let changedRefs = 0;
    let unknownRefs = 0;
    for (const slot of slots) {
      const state = slot.publish_state ?? 'unknown';
      counts.set(state, (counts.get(state) ?? 0) + 1);
      if (slot.anchor_changed) changedRefs++;
      if (lacksAnchorRecord(slot)) unknownRefs++;
      for (const anchor of slot.depends_on) {
        anchors.set(anchor, (anchors.get(anchor) ?? 0) + 1);
      }
    }
    return { counts, anchors, changedRefs, unknownRefs };
  }, [slots]);
  const anchor = scope.startsWith('anchor:') ? scope.slice('anchor:'.length) : null;
  const title = anchor
    ? `${anchor}에 직접 연결된 슬롯`
    : scope === 'anchor_changed'
      ? '선정본 생성에 사용한 앵커의 변경이 확인된 슬롯'
      : scope === 'anchor_unknown'
        ? '생성 시점의 앵커와 비교할 수 없는 파생 선정본'
        : '마지막 배포 기록과 현재 선정·크롭·출력 설정을 비교해요. 실제 파일은 배포할 때 확인해요.';
  return (
    <select
      aria-label="배포 및 앵커 필터"
      title={title}
      className={`review-scope num${scope === 'all' ? '' : ' is-active'}`}
      value={scope}
      onChange={(event) => onChange(event.target.value as ReviewScope)}
    >
      <option value="all">배포·앵커 전체</option>
      <optgroup label="마지막 배포 기록 기준">
        {Object.entries(PUBLISH_LABELS).map(([key, label]) => (
          <option key={key} value={key}>
            {label} ({counts.get(key) ?? 0})
          </option>
        ))}
      </optgroup>
      <optgroup label="생성에 사용한 앵커 기준">
        <option value="anchor_changed">앵커 변경 ({changedRefs})</option>
        <option value="anchor_unknown">앵커 기록 없음 ({unknownRefs})</option>
      </optgroup>
      {anchors.size > 0 || anchor ? (
        <optgroup label="앵커에 직접 연결된 슬롯">
          {anchor && !anchors.has(anchor) ? <option value={scope}>{anchor} (0)</option> : null}
          {Array.from(anchors, ([id, count]) => (
            <option key={id} value={`anchor:${id}`}>
              {id} ({count})
            </option>
          ))}
        </optgroup>
      ) : null}
    </select>
  );
}
