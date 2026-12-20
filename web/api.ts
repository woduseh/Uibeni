import { convertFileSrc, invoke } from '@tauri-apps/api/core';
import { type UnlistenFn, listen } from '@tauri-apps/api/event';
import type { StudioCandidateView } from './types';

export function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

export function resolveImageSrc(absPath: string | null | undefined): string | null {
  if (!absPath) return null;
  if (
    absPath.startsWith('data:') ||
    absPath.startsWith('http://') ||
    absPath.startsWith('https://')
  ) {
    return absPath;
  }
  if (isTauriRuntime()) {
    return convertFileSrc(absPath);
  }
  return absPath;
}

export function resolveThumbSrc(cand: StudioCandidateView | null | undefined): string | null {
  if (!cand) return null;
  return resolveImageSrc(cand.thumb_path ?? cand.abs_path);
}

export async function invokeTauri<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  return invoke<T>(cmd, args);
}

export async function rpc<T>(method: string, params?: Record<string, unknown>): Promise<T> {
  const request = params ? { method, params } : { method };
  return invoke<T>('rpc_dispatch', { request });
}

export async function subscribeTauriEvent<T>(
  eventName: string,
  handler: (payload: T) => void,
): Promise<UnlistenFn | null> {
  if (!isTauriRuntime()) return null;
  return listen<T>(eventName, (event) => {
    handler(event.payload);
  });
}
