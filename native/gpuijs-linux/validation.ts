import { isRecord } from '../../app/src/lib/is-record'

const appUrlSchemes = ['x-github-desktop-auth:', 'x-github-desktop-dev-auth:']

/** Recognize the desktop callback URLs accepted by the harness. */
export function isAppUrl(value: unknown): value is string {
  return (
    typeof value === 'string' &&
    appUrlSchemes.some(scheme => value.startsWith(scheme))
  )
}

/** Decode the callback forwarder's JSON array and keep recognized URLs. */
export function parseAppUrls(payload: string): string[] {
  const values: unknown = JSON.parse(payload)
  return Array.isArray(values) ? values.filter(isAppUrl) : []
}

interface IDesktopShim {
  on(
    event: 'url-action',
    listener: (sender: unknown, action: unknown) => void
  ): void
  send(channel: 'set-window-zoom-factor', factor: number): void
  send(channel: 'execute-menu-item-by-id', id: string): void
  invoke(channel: 'get-current-window-zoom-factor'): Promise<unknown>
  readonly __transport?: unknown
}

/** Check the debug harness's subset of the renderer bridge. */
export function isDesktopShim(value: unknown): value is IDesktopShim {
  return (
    isRecord(value) &&
    typeof value.on === 'function' &&
    typeof value.send === 'function' &&
    typeof value.invoke === 'function'
  )
}
