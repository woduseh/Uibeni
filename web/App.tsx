import {
  Activity,
  Download,
  FolderOpen,
  FolderPlus,
  Lock,
  RefreshCw,
  ShieldCheck,
} from 'lucide-react';
import { useCallback, useMemo, useState } from 'react';
import { type StudioClient, createStudioClient } from './client';
import { ExportModal } from './components/ExportModal';
import { PreflightModal } from './components/PreflightModal';
import { ReviewWorkspace } from './components/ReviewWorkspace';
import { ErrorBanner } from './components/ToastStack';
import { useAtelierSession } from './hooks/useAtelierSession';

function BeniHankoMark() {
  return (
    <svg
      className="brand-hanko"
      width="24"
      height="24"
      viewBox="0 0 24 24"
      fill="none"
      aria-hidden="true"
    >
      <rect x="1.5" y="1.5" width="21" height="21" rx="4" fill="#E0435B" />
      <rect x="4" y="4" width="16" height="16" rx="2" stroke="#15171B" strokeWidth="1.4" />
      <path
        d="M8.5 7.8V13.1C8.5 15.1 9.95 16.5 12 16.5C14.05 16.5 15.5 15.1 15.5 13.1V7.8"
        stroke="#F5F6F8"
        strokeWidth="2.1"
        strokeLinecap="round"
      />
    </svg>
  );
}

interface AppProps {
  client?: StudioClient;
}

export function App({ client: injectedClient }: AppProps = {}) {
  const client = useMemo(() => injectedClient ?? createStudioClient(), [injectedClient]);

  const [queueDrawerOpen, setQueueDrawerOpen] = useState(false);
  const [exportOpen, setExportOpen] = useState(false);
  const [preflightOpen, setPreflightOpen] = useState(false);
  const [initDir, setInitDir] = useState('');
  const [initName, setInitName] = useState('');
  const [initPreset, setInitPreset] = useState('nai-v5');
  const [initTargetBot, setInitTargetBot] = useState('');

  const session = useAtelierSession({
    client,
    onWorkspaceSwitched() {
      setQueueDrawerOpen(false);
      setExportOpen(false);
      setPreflightOpen(false);
    },
  });
  const {
    workspaceDir,
    setWorkspaceDir,
    snapshot,
    recentWorkspaces,
    exportReport,
    setExportReport,
    preflightLoading,
    preflightSummary,
    doctorLoading,
    doctorReport,
    envLoading,
    envStatus,
    loading,
    busy,
    createWorkspace,
    errorMessage,
    setErrorMessage,
    refreshWorkspace,
    lockAllStaged,
    pickFolder,
    runPreflight,
    runDoctor,
    runEnvStatus,
    runExport,
    modalToasts,
    dismissModalToast,
  } = session;
  const availableTargets = useMemo(() => {
    if (!snapshot) return [];
    const set = new Set<string>();
    for (const slot of snapshot.slots) {
      if (slot.target?.trim()) set.add(slot.target.trim());
    }
    return Array.from(set).sort();
  }, [snapshot]);
  const handlePickFolder = useCallback(async () => {
    const picked = await client.pickFolder();
    if (picked) {
      setWorkspaceDir(picked);
      await refreshWorkspace(picked);
    }
  }, [client, setWorkspaceDir, refreshWorkspace]);

  async function handleCreateWorkspace(event: React.FormEvent) {
    event.preventDefault();
    if (!initDir.trim() || !initName.trim()) {
      setErrorMessage('새 공방 폴더 경로와 이름을 모두 입력해 주세요.');
      return;
    }
    await createWorkspace(
      initDir.trim(),
      initName.trim(),
      initTargetBot.trim() || null,
      initPreset,
    );
  }

  const handleRunPreflight = useCallback(async () => {
    if (!snapshot) return;
    setPreflightOpen(true);
    const ok = await runPreflight(true);
    if (ok === false) {
      setPreflightOpen(false);
    }
  }, [snapshot, runPreflight]);

  const queueCounts = snapshot?.queue.counts;
  const activeQueueTotal = queueCounts
    ? queueCounts.queued +
      queueCounts.running +
      queueCounts.submitting +
      queueCounts.cancelling +
      queueCounts.waiting_anchor
    : 0;
  return (
    <div className="studio-shell">
      <header className="studio-header">
        <div className="brand-block">
          <BeniHankoMark />
          <h1 className="brand-wordmark">Uibeni</h1>
          {snapshot ? <span className="brand-workspace">{snapshot.workspace_name}</span> : null}
        </div>

        <div className="workspace-bar">
          <input
            type="text"
            list="uibeni-recent-list"
            value={workspaceDir}
            onChange={(event) => setWorkspaceDir(event.target.value)}
            placeholder="에셋 공방 폴더 경로 입력"
            aria-label="에셋 공방 폴더 경로"
            onKeyDown={(event) => {
              if (event.key === 'Enter') {
                void refreshWorkspace(workspaceDir);
              }
            }}
          />
          <datalist id="uibeni-recent-list">
            {recentWorkspaces.map((dir) => (
              <option key={dir} value={dir} />
            ))}
          </datalist>
          <button
            type="button"
            className="bar-action"
            onClick={() => void handlePickFolder()}
            title="공방 폴더 찾아보기"
          >
            <FolderOpen size={15} />
            <span>폴더</span>
          </button>
          <button
            type="button"
            className="bar-action"
            disabled={loading}
            onClick={() => void refreshWorkspace(workspaceDir)}
            title="공방 새로고침"
          >
            <RefreshCw size={15} className={loading ? 'spin' : undefined} />
            <span>{loading ? '읽는 중' : '불러오기'}</span>
          </button>
        </div>

        <div className="header-actions" inert={session.switching}>
          {snapshot ? (
            <button
              type="button"
              className="btn-secondary"
              disabled={busy}
              onClick={() => void handleRunPreflight()}
              title="프로필·정적 참조·린트·무결성(Doctor)·백엔드 연결 상태 점검"
            >
              <ShieldCheck size={15} />
              <span>사전 점검</span>
            </button>
          ) : null}

          {snapshot ? (
            <button
              type="button"
              className={`btn-secondary queue-toggle-btn${queueCounts && queueCounts.uncertain > 0 ? ' has-warn' : ''}${queueDrawerOpen ? ' is-open' : ''}`}
              onClick={() => setQueueDrawerOpen((prev) => !prev)}
              aria-expanded={queueDrawerOpen}
            >
              <Activity size={15} />
              <span className="num">
                {queueCounts && queueCounts.uncertain > 0
                  ? `확인 필요 ${queueCounts.uncertain}`
                  : activeQueueTotal > 0
                    ? `큐 ${activeQueueTotal}`
                    : '큐 · 로그'}
              </span>
            </button>
          ) : null}

          {snapshot && snapshot.staged_slots > 0 ? (
            <button
              type="button"
              className="btn-secondary header-lock-all-btn"
              disabled={busy}
              onClick={() => void lockAllStaged()}
              aria-label={`전체 가승인 잠금 (${snapshot.staged_slots})`}
              title="가승인(staged) 슬롯을 한 번에 최종 잠금(locked)합니다"
            >
              <Lock size={15} />
              <span className="num">전체 가승인 잠금 ({snapshot.staged_slots})</span>
            </button>
          ) : null}

          <button
            type="button"
            className="btn-primary header-export-btn"
            disabled={!snapshot}
            onClick={() => {
              setErrorMessage(null);
              setExportReport(null);
              setExportOpen(true);
            }}
          >
            <Download size={15} />
            <span>배포하기</span>
          </button>
        </div>
      </header>

      {snapshot ? (
        <ReviewWorkspace
          session={session}
          snapshot={snapshot}
          queueDrawerOpen={queueDrawerOpen}
          onCloseQueue={() => setQueueDrawerOpen(false)}
          otherModalOpen={exportOpen || preflightOpen}
        />
      ) : (
        <>
          {errorMessage ? (
            <ErrorBanner message={errorMessage} onDismiss={() => setErrorMessage(null)} />
          ) : null}

          <main className="board-main">
            {loading ? (
              <div className="empty-state">
                <h2>화실 데이터를 불러오는 중입니다</h2>
                <p>매니페스트, 360px 썸네일 캐시, SQLite 큐 상태를 읽고 있어요.</p>
              </div>
            ) : (
              <section className="launcher-workbench" aria-label="에셋 공방 시작">
                <div className="launcher-lead">
                  <h2>에셋 공방 열기</h2>
                  <p>
                    평문 <code>uibeni.yaml</code> 공방 폴더를 열면 복장×감정 매트릭스 라이트테이블과
                    실시간 큐가 즉시 연결됩니다.
                  </p>
                  <div className="launcher-primary-row">
                    <button
                      type="button"
                      className="btn-primary"
                      onClick={() => void handlePickFolder()}
                    >
                      <FolderOpen size={16} />
                      공방 폴더 찾아보기
                    </button>
                  </div>

                  {recentWorkspaces.length > 0 ? (
                    <div className="launcher-recent">
                      <h3>최근 연 공방</h3>
                      <ul>
                        {recentWorkspaces.map((dir) => (
                          <li key={dir}>
                            <button
                              type="button"
                              className="recent-item"
                              onClick={() => {
                                setWorkspaceDir(dir);
                                void refreshWorkspace(dir);
                              }}
                            >
                              {dir}
                            </button>
                          </li>
                        ))}
                      </ul>
                    </div>
                  ) : null}
                </div>

                <form className="launcher-init" onSubmit={(e) => void handleCreateWorkspace(e)}>
                  <h2>새 공방 초기화</h2>
                  <label className="field-stack">
                    <span>생성할 폴더 경로</span>
                    <input
                      type="text"
                      value={initDir}
                      onChange={(e) => setInitDir(e.target.value)}
                      placeholder="예: D:\ateliers\my-character"
                    />
                  </label>
                  <label className="field-stack">
                    <span>공방 이름</span>
                    <input
                      type="text"
                      value={initName}
                      onChange={(e) => setInitName(e.target.value)}
                      placeholder="예: sample-atelier"
                    />
                  </label>
                  <label className="field-stack">
                    <span>프리셋</span>
                    <select value={initPreset} onChange={(e) => setInitPreset(e.target.value)}>
                      <option value="nai-v5">NovelAI V5 Full (0 Anlas 기본)</option>
                      <option value="comfyui">ComfyUI 2단 워크플로 스타터</option>
                    </select>
                  </label>
                  <label className="field-stack">
                    <span>배포 대상 폴더 경로 (선택)</span>
                    <input
                      type="text"
                      value={initTargetBot}
                      onChange={(e) => setInitTargetBot(e.target.value)}
                      placeholder="예: ../works/native/sample-work"
                    />
                  </label>
                  <button type="submit" className="btn-secondary" disabled={busy}>
                    <FolderPlus size={15} />새 공방 만들고 열기
                  </button>
                </form>
              </section>
            )}
          </main>
        </>
      )}
      {snapshot && exportOpen ? (
        <ExportModal
          workspaceName={snapshot.workspace_name}
          targetBotDir={snapshot.target_bot_dir}
          availableTargets={availableTargets}
          lockedSlots={snapshot.locked_slots}
          stagedSlots={snapshot.staged_slots}
          busy={busy}
          report={exportReport}
          onClearReport={() => setExportReport(null)}
          onPickFolder={pickFolder}
          onRunExport={runExport}
          onClose={() => setExportOpen(false)}
          toasts={modalToasts}
          onDismissToast={dismissModalToast}
        />
      ) : null}

      {snapshot && preflightOpen ? (
        <PreflightModal
          workspaceName={snapshot.workspace_name}
          loading={preflightLoading}
          summary={preflightSummary}
          doctorLoading={doctorLoading}
          doctorReport={doctorReport}
          envLoading={envLoading}
          envStatus={envStatus}
          onRerun={() => void handleRunPreflight()}
          onRunDoctor={() => void runDoctor()}
          onRunEnvStatus={() => void runEnvStatus()}
          onClose={() => setPreflightOpen(false)}
          toasts={modalToasts}
          onDismissToast={dismissModalToast}
        />
      ) : null}
    </div>
  );
}
