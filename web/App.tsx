import { invoke } from '@tauri-apps/api/core';
import { Anchor, FolderOpen, Layers, Lock, RefreshCw, Sparkles } from 'lucide-react';
import { useState } from 'react';

interface ResolvedSlot {
  id: string;
  role: 'inline' | 'icon' | 'reference';
  output_rel_path: string;
  depends_on: string[];
  depth: number;
  is_anchor: boolean;
}

interface SlotPlanSummary {
  workspace_name: string;
  default_profile: string | null;
  total_slots: number;
  anchor_slots: number;
  max_depth: number;
  slots: ResolvedSlot[];
}

const SAMPLE_PLAN: SlotPlanSummary = {
  workspace_name: '샘플 화실 (미리보기)',
  default_profile: 'profiles/nai-v45-ref.yaml',
  total_slots: 6,
  anchor_slots: 1,
  max_depth: 1,
  slots: [
    {
      id: 'Hinano_Home_default',
      role: 'inline',
      output_rel_path: 'assets/other/image/Hinano_Home_default.webp',
      depends_on: [],
      depth: 0,
      is_anchor: true,
    },
    {
      id: 'Hinano_Home_smile',
      role: 'inline',
      output_rel_path: 'assets/other/image/Hinano_Home_smile.webp',
      depends_on: ['Hinano_Home_default'],
      depth: 1,
      is_anchor: false,
    },
    {
      id: 'Hinano_Home_angry',
      role: 'inline',
      output_rel_path: 'assets/other/image/Hinano_Home_angry.webp',
      depends_on: ['Hinano_Home_default'],
      depth: 1,
      is_anchor: false,
    },
    {
      id: 'Hinano_Home_embarrassed',
      role: 'inline',
      output_rel_path: 'assets/other/image/Hinano_Home_embarrassed.webp',
      depends_on: ['Hinano_Home_default'],
      depth: 1,
      is_anchor: false,
    },
    {
      id: 'Hinano_Kitchen_default',
      role: 'inline',
      output_rel_path: 'assets/other/image/Hinano_Kitchen_default.webp',
      depends_on: ['Hinano_Home_default'],
      depth: 1,
      is_anchor: false,
    },
    {
      id: 'Hinano_Main_Icon',
      role: 'icon',
      output_rel_path: 'assets/icon/image/main.png',
      depends_on: [],
      depth: 0,
      is_anchor: false,
    },
  ],
};

function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

export function App() {
  const [workspaceDir, setWorkspaceDir] = useState('');
  const [plan, setPlan] = useState<SlotPlanSummary>(SAMPLE_PLAN);
  const [statusMessage, setStatusMessage] = useState(
    '에셋 공방 경로를 입력해 슬롯 플랜을 불러오세요.',
  );
  const [errorMessage, setErrorMessage] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);

  async function handleLoadPlan() {
    const trimmed = workspaceDir.trim();
    if (!trimmed) {
      setErrorMessage('에셋 공방 폴더 경로를 입력해 주세요.');
      return;
    }
    if (!isTauriRuntime()) {
      setErrorMessage(
        '브라우저 단독 미리보기 모드입니다. Tauri 스튜디오 앱에서 공방을 열어 주세요.',
      );
      return;
    }
    setLoading(true);
    setErrorMessage(null);
    try {
      const loaded = await invoke<SlotPlanSummary>('rpc_dispatch', {
        request: {
          method: 'load_plan',
          params: { workspace_dir: trimmed },
        },
      });
      setPlan(loaded);
      setStatusMessage(
        `${loaded.workspace_name} · 총 ${loaded.total_slots}개 슬롯 (앵커 ${loaded.anchor_slots}개)`,
      );
    } catch (err) {
      setErrorMessage(String(err));
    } finally {
      setLoading(false);
    }
  }

  return (
    <div className="studio-shell">
      <header className="studio-header">
        <div className="brand-block">
          <span className="brand-dot" />
          <div>
            <h1>Uibeni Studio</h1>
            <p className="brand-sub">슬롯 컨택트 시트 검수 · 단축키 선별 · 큐 모니터</p>
          </div>
        </div>
        <div className="workspace-bar">
          <FolderOpen size={16} />
          <input
            type="text"
            value={workspaceDir}
            onChange={(event) => setWorkspaceDir(event.target.value)}
            placeholder="C:\Users\wodus\ai-workspace\uikobo\ateliers\fujimiya-hinano"
            onKeyDown={(event) => {
              if (event.key === 'Enter') {
                void handleLoadPlan();
              }
            }}
          />
          <button type="button" onClick={() => void handleLoadPlan()} disabled={loading}>
            <RefreshCw size={14} />
            {loading ? '불러오는 중...' : '플랜 열기'}
          </button>
        </div>
      </header>

      <section className="summary-strip">
        <div className="stat-chip">
          <Layers size={15} />
          <span>전체 슬롯</span>
          <strong>{plan.total_slots}</strong>
        </div>
        <div className="stat-chip">
          <Anchor size={15} />
          <span>기준 앵커 (REF)</span>
          <strong>{plan.anchor_slots}</strong>
        </div>
        <div className="stat-chip">
          <Sparkles size={15} />
          <span>AI 가승인 (staged)</span>
          <strong>0</strong>
        </div>
        <div className="stat-chip">
          <Lock size={15} />
          <span>사용자 확정 (locked)</span>
          <strong>0</strong>
        </div>
        <div className="status-text">{statusMessage}</div>
      </section>

      {errorMessage ? <div className="error-banner">{errorMessage}</div> : null}

      <main className="slot-grid">
        {plan.slots.map((slot) => (
          <article key={slot.id} className="slot-card">
            <div className="slot-card-top">
              <span className="slot-id">{slot.id}</span>
              <div className="badge-row">
                {slot.is_anchor ? <span className="badge badge-anchor">REF 앵커</span> : null}
                <span className="badge badge-depth">d{slot.depth}</span>
                <span className="badge badge-empty">미선정</span>
              </div>
            </div>
            <div className="slot-preview-placeholder">
              <span>{slot.is_anchor ? '기준 앵커 대기 중' : '후보 컨택트 시트 대기 중'}</span>
            </div>
            <div className="slot-meta">
              <div className="slot-path">{slot.output_rel_path}</div>
              {slot.depends_on.length > 0 ? (
                <div className="slot-deps">참조: {slot.depends_on.join(', ')}</div>
              ) : null}
            </div>
          </article>
        ))}
      </main>
    </div>
  );
}
