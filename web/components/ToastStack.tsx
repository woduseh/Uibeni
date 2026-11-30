import { RotateCcw, X } from 'lucide-react';
import type { ToastItem } from '../types';

interface ToastStackProps {
  toasts: ToastItem[];
  lifted?: boolean;
  onDismiss: (id: string) => void;
}

export function ToastStack({ toasts, lifted = false, onDismiss }: ToastStackProps) {
  if (toasts.length === 0) return null;

  return (
    <output
      className={`toast-stack${lifted ? ' is-lifted' : ''}`}
      aria-live="polite"
      aria-label="작업 알림"
    >
      {toasts.map((toast) => (
        <div key={toast.id} className={`toast-card tone-${toast.tone ?? 'info'}`}>
          <span className="toast-message">{toast.message}</span>
          {toast.actionLabel && toast.onAction ? (
            <button
              type="button"
              className="toast-action-btn"
              onClick={() => {
                toast.onAction?.();
                onDismiss(toast.id);
              }}
            >
              <RotateCcw size={13} />
              <span>{toast.actionLabel}</span>
            </button>
          ) : null}
          <button
            type="button"
            className="toast-close-btn"
            aria-label="알림 닫기"
            onClick={() => onDismiss(toast.id)}
          >
            <X size={14} />
          </button>
        </div>
      ))}
    </output>
  );
}
