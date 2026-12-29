import { AlertTriangle, CheckCircle2, RefreshCw, X } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import type { DoctorReport, EnvStatusReport, PreflightSummary, ToastItem } from '../types';
import { ToastStack } from './ToastStack';

type DiagnosticTab = 'preflight' | 'doctor' | 'env';

interface PreflightModalProps {
  workspaceName: string;
  loading: boolean;
  summary: PreflightSummary | null;
  doctorLoading?: boolean;
  doctorReport?: DoctorReport | null;
  envLoading?: boolean;
  envStatus?: EnvStatusReport | null;
  onRerun: () => void;
  onRunDoctor?: () => void;
  onRunEnvStatus?: () => void;
  onClose: () => void;
  toasts?: ToastItem[];
  onDismissToast?: (id: string) => void;
}

function formatGib(bytes?: number | null): string | null {
  if (!bytes || bytes <= 0) return null;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(1)} GB`;
}

export function PreflightModal({
  workspaceName,
  loading,
  summary,
  doctorLoading = false,
  doctorReport = null,
  envLoading = false,
  envStatus = null,
  onRerun,
  onRunDoctor,
  onRunEnvStatus,
  onClose,
  toasts = [],
  onDismissToast,
}: PreflightModalProps) {
  const [tab, setTab] = useState<DiagnosticTab>('preflight');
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

  const showDiagnosticTabs = Boolean(onRunDoctor || onRunEnvStatus || doctorReport || envStatus);

  function selectTab(next: DiagnosticTab) {
    setTab(next);
    if (next === 'doctor' && !doctorReport && !doctorLoading) {
      onRunDoctor?.();
    } else if (next === 'env' && !envStatus && !envLoading) {
      onRunEnvStatus?.();
    }
  }

  function handleRerunActive() {
    if (tab === 'doctor') {
      onRunDoctor?.();
    } else if (tab === 'env') {
      onRunEnvStatus?.();
    } else {
      onRerun();
    }
  }

  const activeLoading = tab === 'doctor' ? doctorLoading : tab === 'env' ? envLoading : loading;
  const issues = summary?.preflight_issues ?? [];
  const lintWarnings = summary?.lint_warnings ?? [];
  const hasProblems = issues.length > 0 || lintWarnings.length > 0;
  const doctorHasProblems = Boolean(
    doctorReport &&
      (doctorReport.errors.length > 0 ||
        doctorReport.warnings.length > 0 ||
        doctorReport.unregistered_originals.length > 0),
  );
  const nai = envStatus?.novelai;
  const comfy = envStatus?.comfyui;
  const naiTotalAnlas = nai?.account?.anlas
    ? nai.account.anlas.subscription + nai.account.anlas.purchased
    : null;

  return (
    <dialog
      ref={dialogRef}
      className="modal-backdrop"
      aria-label="공방 사전 점검"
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
            <h2>공방 사전 점검 (Preflight)</h2>
            <p className="export-sub">
              {workspaceName} · 프로필·정적 @image·무결성(Doctor)·백엔드 연결 상태 점검
            </p>
          </div>
          <button type="button" className="icon-btn" aria-label="닫기" onClick={onClose}>
            <X size={18} />
          </button>
        </header>

        <div className="export-body">
          {showDiagnosticTabs ? (
            <div className="segmented-control" role="tablist" aria-label="진단 항목">
              <button
                type="button"
                role="tab"
                aria-selected={tab === 'preflight'}
                className={tab === 'preflight' ? 'seg-item active' : 'seg-item'}
                onClick={() => selectTab('preflight')}
              >
                사전 점검
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={tab === 'doctor'}
                className={tab === 'doctor' ? 'seg-item active' : 'seg-item'}
                onClick={() => selectTab('doctor')}
              >
                무결성 점검
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={tab === 'env'}
                className={tab === 'env' ? 'seg-item active' : 'seg-item'}
                onClick={() => selectTab('env')}
              >
                백엔드 상태
              </button>
            </div>
          ) : null}

          {tab === 'preflight' ? (
            loading ? (
              <p className="export-note">
                프로필 참조 파일과 ComfyUI 설치 노드를 점검하고 있어요...
              </p>
            ) : summary ? (
              <>
                <div className="export-summary-line num">
                  <span>전체 슬롯 {summary.total_slots}개</span>
                  <span>미선정 예상 {summary.estimated_anlas_total} Anlas</span>
                  <span className={issues.length === 0 ? 'tone-ok' : 'tone-warn'}>
                    진단 이슈 {issues.length}건
                  </span>
                  <span className={lintWarnings.length === 0 ? 'tone-ok' : 'tone-warn'}>
                    태그 린트 {lintWarnings.length}건
                  </span>
                </div>

                {!hasProblems ? (
                  <div className="preflight-ok-box">
                    <CheckCircle2 size={18} />
                    <span>
                      모든 프로필·정적 참조 파일·ComfyUI 노드/모델·프롬프트 태그 점검을 통과했어요.
                    </span>
                  </div>
                ) : (
                  <>
                    {issues.length > 0 ? (
                      <ul className="export-list">
                        {issues.map((issue, idx) => (
                          <li
                            key={`${issue.code}-${issue.target}-${idx}`}
                            className="preflight-issue-row"
                          >
                            <div className="preflight-issue-head">
                              <AlertTriangle
                                size={14}
                                className={issue.severity === 'error' ? 'tone-beni' : 'tone-warn'}
                              />
                              <strong className="num">{issue.code}</strong>
                              <span className="tone-muted preflight-target">{issue.target}</span>
                            </div>
                            <p className="preflight-issue-msg">{issue.message}</p>
                          </li>
                        ))}
                      </ul>
                    ) : (
                      <div className="preflight-ok-box">
                        <CheckCircle2 size={18} />
                        <span>
                          프로필·참조·ComfyUI 오류는 없지만 아래 태그 린트 경고를 확인해 주세요.
                        </span>
                      </div>
                    )}

                    {lintWarnings.length > 0 ? (
                      <div className="preflight-lint-section">
                        <h3 className="preflight-subhead num">
                          프롬프트 · 태그 린트 경고 ({lintWarnings.length}건)
                        </h3>
                        <ul className="export-list">
                          {lintWarnings.map((w, idx) => (
                            <li
                              key={`${w.slot_id}-${w.scope}-${w.tag}-${idx}`}
                              className="preflight-issue-row"
                            >
                              <div className="preflight-issue-head">
                                <AlertTriangle size={14} className="tone-warn" />
                                <strong className="num">{w.slot_id}</strong>
                                <span className="tone-muted preflight-target">
                                  {w.code} · {w.scope}
                                </span>
                              </div>
                              <p className="preflight-issue-msg">
                                {w.message}
                                {w.suggestions && w.suggestions.length > 0
                                  ? ` (추천: ${w.suggestions.join(', ')})`
                                  : ''}
                              </p>
                            </li>
                          ))}
                        </ul>
                      </div>
                    ) : null}
                  </>
                )}
              </>
            ) : null
          ) : tab === 'doctor' ? (
            doctorLoading ? (
              <p className="export-note">원본 이미지·선정·배포 기록 해시를 대조하고 있어요...</p>
            ) : doctorReport ? (
              <>
                <div className="export-summary-line num">
                  <span>슬롯 {doctorReport.slots}</span>
                  <span>후보 {doctorReport.candidates}</span>
                  <span>선정 {doctorReport.selections}</span>
                  <span>검증 배포 {doctorReport.verified_outputs}</span>
                  <span className={doctorReport.errors.length === 0 ? 'tone-ok' : 'tone-beni'}>
                    오류 {doctorReport.errors.length}
                  </span>
                  <span className={doctorReport.warnings.length === 0 ? 'tone-ok' : 'tone-warn'}>
                    경고 {doctorReport.warnings.length}
                  </span>
                </div>

                {!doctorHasProblems ? (
                  <div className="preflight-ok-box">
                    <CheckCircle2 size={18} />
                    <span>원본 파일, 선정 기록, 배포 해시가 모두 정상이에요.</span>
                  </div>
                ) : (
                  <>
                    {doctorReport.errors.length > 0 ? (
                      <ul className="export-list" aria-label="무결성 오류">
                        {doctorReport.errors.map((err, idx) => (
                          <li key={`err-${idx}`} className="preflight-issue-row">
                            <div className="preflight-issue-head">
                              <AlertTriangle size={14} className="tone-beni" />
                              <strong>오류</strong>
                            </div>
                            <p className="preflight-issue-msg">{err}</p>
                          </li>
                        ))}
                      </ul>
                    ) : null}

                    {doctorReport.warnings.length > 0 ? (
                      <ul className="export-list" aria-label="무결성 경고">
                        {doctorReport.warnings.map((warn, idx) => (
                          <li key={`warn-${idx}`} className="preflight-issue-row">
                            <div className="preflight-issue-head">
                              <AlertTriangle size={14} className="tone-warn" />
                              <strong>경고</strong>
                            </div>
                            <p className="preflight-issue-msg">{warn}</p>
                          </li>
                        ))}
                      </ul>
                    ) : null}

                    {doctorReport.unregistered_originals.length > 0 ? (
                      <div className="preflight-lint-section">
                        <h3 className="preflight-subhead num">
                          미등록 원본 파일 ({doctorReport.unregistered_originals.length}건)
                        </h3>
                        <ul className="export-list" aria-label="미등록 원본 파일">
                          {doctorReport.unregistered_originals.map((rel) => (
                            <li key={rel} className="preflight-issue-row num">
                              <span className="preflight-target">{rel}</span>
                            </li>
                          ))}
                        </ul>
                      </div>
                    ) : null}
                  </>
                )}
              </>
            ) : (
              <p className="export-note">다시 점검을 눌러 공방 무결성을 확인해 보세요.</p>
            )
          ) : envLoading ? (
            <p className="export-note">NovelAI 계정과 ComfyUI 서버 연결을 확인하고 있어요...</p>
          ) : envStatus ? (
            <div className="export-options">
              <div className="preflight-issue-row">
                <div className="preflight-issue-head">
                  <strong>NovelAI</strong>
                  <span
                    className={
                      nai?.reachable ? 'tone-ok' : nai?.configured ? 'tone-beni' : 'tone-warn'
                    }
                  >
                    {nai?.reachable ? '연결됨' : nai?.configured ? '연결 실패' : '토큰 미설정'}
                  </span>
                  {nai?.source && nai.source !== 'none' ? (
                    <span className="tone-muted num">출처: {nai.source}</span>
                  ) : null}
                </div>
                {nai?.account ? (
                  <p className="preflight-issue-msg num">
                    {nai.account.tier ? `티어 ${nai.account.tier}` : '구독 확인됨'}
                    {naiTotalAnlas !== null && nai.account.anlas
                      ? ` · 잔여 ${naiTotalAnlas} Anlas (구독 ${nai.account.anlas.subscription} + 구매 ${nai.account.anlas.purchased})`
                      : ''}
                    {nai.account.usage ? ` · V5 사용량 ${nai.account.usage.percent}%` : ''}
                  </p>
                ) : nai?.error ? (
                  <p className="preflight-issue-msg tone-beni">{nai.error}</p>
                ) : (
                  <p className="export-note">
                    토큰은 CLI의 <code>uibeni auth set-novelai-token --stdin</code> 또는{' '}
                    <code>NOVELAI_API_TOKEN</code> 환경 변수로 설정합니다.
                  </p>
                )}
              </div>

              <div className="preflight-issue-row">
                <div className="preflight-issue-head">
                  <strong>ComfyUI</strong>
                  <span className={comfy?.reachable ? 'tone-ok' : 'tone-beni'}>
                    {comfy?.reachable ? '연결됨' : '연결 안 됨'}
                  </span>
                  {comfy?.url ? <span className="tone-muted num">{comfy.url}</span> : null}
                </div>
                {comfy?.system ? (
                  <p className="preflight-issue-msg num">
                    {[
                      comfy.system.comfyui_version ? `v${comfy.system.comfyui_version}` : null,
                      comfy.system.python_version ? `Python ${comfy.system.python_version}` : null,
                      comfy.system.devices?.[0]
                        ? [
                            comfy.system.devices[0].name,
                            formatGib(comfy.system.devices[0].vram_total),
                          ]
                            .filter(Boolean)
                            .join(' ')
                        : null,
                    ]
                      .filter(Boolean)
                      .join(' · ') || '응답 정상'}
                  </p>
                ) : comfy?.error ? (
                  <p className="preflight-issue-msg tone-muted">{comfy.error}</p>
                ) : null}
              </div>
            </div>
          ) : (
            <p className="export-note">다시 점검을 눌러 백엔드 연결 상태를 확인해 보세요.</p>
          )}

          <div className="export-actions">
            <button
              type="button"
              className="btn-secondary"
              disabled={activeLoading}
              onClick={handleRerunActive}
            >
              <RefreshCw size={15} className={activeLoading ? 'spin' : undefined} />
              다시 점검
            </button>
            <button type="button" className="btn-primary" onClick={onClose}>
              닫기
            </button>
          </div>
        </div>
      </div>
      {onDismissToast ? <ToastStack toasts={toasts} onDismiss={onDismissToast} /> : null}
    </dialog>
  );
}
