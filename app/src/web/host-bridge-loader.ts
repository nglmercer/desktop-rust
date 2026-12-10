/**
 * Injected before the UI entry. Mirrors `rust/crates/desktop-app/web/ipc-shim.ts`
 * for the Vite dev / loopback-bridge path. In the production Tao/Wry host,
 * the compiled IPC bootstrap is already injected via the Wry
 * initialization script and `window.__desktop` exists — this loader is a
 * no-op there. Otherwise it installs a minimal `__desktop` marker and,
 * when the page was served by the Rust bridge (`desktop-rs serve`, Termux
 * or the loopback server), attaches the typed WebSocket transport. Legacy
 * `desktop.io.*` and synchronous shell commands are not supported by it.
 *
 * Typed requests wait for authenticated WebSocket readiness. The marker
 * remains distinct from the real Wry bridge for subsequent client instances.
 */
import { backend } from '../backend/client'
import { BundleRoot } from './bundle'
import { parseAppURL } from '../lib/parse-app-url'

if (typeof window !== 'undefined' && !Reflect.get(window, '__desktop')) {
  const client = backend()
  const subscriptions = new Map<
    string,
    Map<(...args: unknown[]) => void, () => void>
  >()

  type ShellMenuItem = {
    id: string
    label?: string
    type: 'menuItem' | 'separator' | 'submenuItem'
    enabled?: boolean
    visible?: boolean
    accelerator?: string | null
    accessKey?: string | null
    checked?: boolean
    menu?: { id: string; type: 'menu'; items: ShellMenuItem[] }
  }

  const accessKey = (label: string) => label.match(/&([^&])/)?.[1] ?? null
  const shellItem = (
    id: string,
    label: string,
    accelerator: string | null = null
  ): ShellMenuItem => ({
    id,
    label,
    type: 'menuItem',
    enabled: true,
    visible: true,
    accelerator,
    accessKey: accessKey(label),
  })
  const shellSeparator = (id: string): ShellMenuItem => ({
    id,
    type: 'separator',
    visible: true,
  })
  const shellSubmenu = (
    id: string,
    label: string,
    items: ShellMenuItem[]
  ): ShellMenuItem => ({
    id,
    label,
    type: 'submenuItem',
    enabled: true,
    visible: true,
    accessKey: accessKey(label),
    menu: { id, type: 'menu', items },
  })
  const defaultShellMenuItems = (): ShellMenuItem[] => [
    shellSubmenu('file', '&File', [
      shellItem('new-repository', 'New &repository…', 'CmdOrCtrl+N'),
      shellSeparator('file-separator-1'),
      shellItem(
        'add-local-repository',
        'Add &local repository…',
        'CmdOrCtrl+O'
      ),
      shellItem('clone-repository', 'Clo&ne repository…', 'CmdOrCtrl+Shift+O'),
      shellSeparator('file-separator-2'),
      shellItem('preferences', '&Options…', 'CmdOrCtrl+,'),
      shellSeparator('file-separator-3'),
      shellItem('quit', 'E&xit', 'CmdOrCtrl+Q'),
    ]),
    shellSubmenu('edit', '&Edit', [
      shellItem('edit-undo', '&Undo'),
      shellItem('edit-redo', '&Redo'),
      shellSeparator('edit-separator-1'),
      shellItem('edit-cut', 'Cu&t'),
      shellItem('edit-copy', '&Copy'),
      shellItem('edit-paste', '&Paste'),
      shellItem('edit-select-all', 'Select &all', 'CmdOrCtrl+A'),
      shellSeparator('edit-separator-2'),
      shellItem('find', '&Find', 'CmdOrCtrl+F'),
    ]),
    shellSubmenu('view', '&View', [
      shellItem('show-changes', '&Changes', 'CmdOrCtrl+1'),
      shellItem('show-history', '&History', 'CmdOrCtrl+2'),
      shellItem('show-repository-list', 'Repository &list', 'CmdOrCtrl+T'),
      shellItem('show-branches-list', '&Branches list', 'CmdOrCtrl+B'),
      shellItem('show-worktrees-list', 'Wor&ktrees list', 'CmdOrCtrl+Alt+W'),
      shellSeparator('view-separator-1'),
      shellItem('go-to-commit-message', 'Go to &Summary', 'CmdOrCtrl+G'),
      shellItem('toggle-stashed-changes', 'Sho&w stashed changes', 'Ctrl+H'),
      shellItem(
        'toggle-changes-filter',
        'Hide Toggle Chan&ges Filter',
        'CmdOrCtrl+L'
      ),
      shellItem('toggle-full-screen', 'Toggle &full screen', 'F11'),
      shellSeparator('view-separator-2'),
      shellItem('zoom-reset', 'Reset zoom', 'CmdOrCtrl+0'),
      shellItem('zoom-in', 'Zoom in', 'CmdOrCtrl+='),
      shellItem('zoom-out', 'Zoom out', 'CmdOrCtrl+-'),
      shellItem(
        'increase-active-resizable-width',
        'Expand active resizable',
        'CmdOrCtrl+9'
      ),
      shellItem(
        'decrease-active-resizable-width',
        'Contract active resizable',
        'CmdOrCtrl+8'
      ),
    ]),
    shellSubmenu('repository', '&Repository', [
      shellItem('push', 'P&ush', 'CmdOrCtrl+P'),
      shellItem('pull', 'Pu&ll', 'CmdOrCtrl+Shift+P'),
      shellItem('fetch', '&Fetch', 'CmdOrCtrl+Shift+T'),
      shellItem('remove-repository', '&Remove…', 'CmdOrCtrl+Backspace'),
      shellSeparator('repository-separator-1'),
      shellItem(
        'view-repository-on-github',
        '&View on GitHub',
        'CmdOrCtrl+Shift+G'
      ),
      shellItem('open-in-shell', 'O&pen in shell', 'Ctrl+`'),
      shellItem(
        'open-working-directory',
        'Show in your File Manager',
        'CmdOrCtrl+Shift+F'
      ),
      shellItem(
        'open-external-editor',
        '&Open in external editor',
        'CmdOrCtrl+Shift+A'
      ),
      shellItem(
        'open-with-external-editor',
        'Open &with…',
        'CmdOrCtrl+Shift+Alt+A'
      ),
      shellSeparator('repository-separator-2'),
      shellItem(
        'create-issue-in-repository-on-github',
        'Create &issue on GitHub',
        'CmdOrCtrl+I'
      ),
      shellSeparator('repository-separator-3'),
      shellItem('create-worktree', 'New work&tree…', 'CmdOrCtrl+Shift+W'),
      shellSeparator('repository-separator-4'),
      shellItem('show-repository-settings', 'Repository &settings…'),
    ]),
    shellSubmenu('branch', '&Branch', [
      shellItem('create-branch', 'New &branch…', 'CmdOrCtrl+Shift+N'),
      shellItem('rename-branch', '&Rename…', 'CmdOrCtrl+Shift+R'),
      shellItem('delete-branch', '&Delete…', 'CmdOrCtrl+Shift+D'),
      shellSeparator('branch-separator-1'),
      shellItem(
        'discard-all-changes',
        'Discard all changes…',
        'CmdOrCtrl+Shift+Backspace'
      ),
      shellItem(
        'stash-all-changes',
        '&Stash all changes…',
        'CmdOrCtrl+Shift+S'
      ),
      shellSeparator('branch-separator-2'),
      shellItem(
        'update-branch-with-contribution-target-branch',
        '&Update from default branch',
        'CmdOrCtrl+Shift+U'
      ),
      shellItem('compare-to-branch', '&Compare to branch', 'CmdOrCtrl+Shift+B'),
      shellItem(
        'merge-branch',
        '&Merge into current branch…',
        'CmdOrCtrl+Shift+M'
      ),
      shellItem(
        'squash-and-merge-branch',
        'Squas&h and merge into current branch…',
        'CmdOrCtrl+Shift+H'
      ),
      shellItem(
        'rebase-branch',
        'R&ebase current branch…',
        'CmdOrCtrl+Shift+E'
      ),
      shellSeparator('branch-separator-3'),
      shellItem('compare-on-github', 'Compare on &GitHub', 'CmdOrCtrl+Shift+C'),
      shellItem('branch-on-github', 'View branch on GitHub', 'CmdOrCtrl+Alt+B'),
      shellItem(
        'preview-pull-request',
        'Preview pull request',
        'CmdOrCtrl+Alt+P'
      ),
      shellItem('create-pull-request', 'Create &pull request', 'CmdOrCtrl+R'),
    ]),
    shellSubmenu('help', '&Help', [
      shellItem('help-report-issue', 'Report issue…'),
      shellItem('help-contact-support', '&Contact GitHub support…'),
      shellItem('help-user-guides', 'Show User Guides'),
      shellItem('help-keyboard-shortcuts', 'Show keyboard shortcuts'),
      shellItem('help-show-logs', 'S&how logs in your File Manager'),
      shellSeparator('help-separator-1'),
      shellItem('about', '&About GitHub Desktop'),
    ]),
  ]

  const cloneShellMenu = () =>
    JSON.parse(
      JSON.stringify({ type: 'menu', items: defaultShellMenuItems() })
    ) as {
      type: 'menu'
      items: ShellMenuItem[]
    }
  let shellMenu = cloneShellMenu()

  const visitMenuItems = (
    items: ShellMenuItem[],
    visit: (item: ShellMenuItem) => boolean
  ): boolean => {
    let changed = false
    for (const item of items) {
      changed = visit(item) || changed
      if (item.menu) changed = visitMenuItems(item.menu.items, visit) || changed
    }
    return changed
  }

  const applyShellMenuState = (updates: unknown): boolean => {
    if (!Array.isArray(updates)) return false
    let changed = false
    for (const update of updates) {
      if (
        typeof update !== 'object' ||
        update === null ||
        typeof (update as { id?: unknown }).id !== 'string' ||
        typeof (update as { state?: unknown }).state !== 'object' ||
        (update as { state?: unknown }).state === null
      ) {
        continue
      }
      const { id, state } = update as {
        id: string
        state: { enabled?: unknown }
      }
      if (typeof state.enabled !== 'boolean') continue
      const enabled = state.enabled
      visitMenuItems(shellMenu.items, item => {
        if (item.id !== id || item.enabled === enabled) return false
        item.enabled = enabled
        changed = true
        return true
      })
    }
    return changed
  }

  const emitLocal = (channel: string, ...args: unknown[]) => {
    for (const listener of subscriptions.get(channel)?.keys() ?? []) {
      try {
        listener({ sender: null }, ...args)
      } catch (error) {
        console.error(error)
      }
    }
  }

  const zoomFactors = [0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0]
  const storedZoom = parseFloat(localStorage.getItem('zoom-factor') ?? '')
  let windowZoomFactor =
    Number.isFinite(storedZoom) && storedZoom > 0 ? storedZoom : 1

  const setGpuijsWindowZoomFactor = (factor: number) => {
    windowZoomFactor = Math.min(2, Math.max(0.67, factor))
    document.documentElement.style.setProperty('zoom', String(windowZoomFactor))
    emitLocal('zoom-factor-changed', windowZoomFactor)
  }

  const stepGpuijsWindowZoom = (direction: 'in' | 'out' | 'reset') => {
    if (direction === 'reset') {
      setGpuijsWindowZoomFactor(1)
      return
    }
    const closest = zoomFactors.reduce((best, factor) =>
      Math.abs(factor - windowZoomFactor) < Math.abs(best - windowZoomFactor)
        ? factor
        : best
    )
    const index = zoomFactors.indexOf(closest)
    const next =
      direction === 'in'
        ? zoomFactors[Math.min(index + 1, zoomFactors.length - 1)]
        : zoomFactors[Math.max(index - 1, 0)]
    setGpuijsWindowZoomFactor(next)
  }

  if (Reflect.get(window, '__GPUIJS_NATIVE__') && windowZoomFactor !== 1) {
    document.documentElement.style.setProperty('zoom', String(windowZoomFactor))
  }

  const acceleratorMatches = (
    accelerator: string,
    event: KeyboardEvent
  ): boolean => {
    const parts = accelerator.split('+')
    const key = parts.pop()?.toLowerCase()
    if (!key) return false
    const modifiers = new Set(parts.map(part => part.toLowerCase()))
    const command = modifiers.has('cmdorctrl') || modifiers.has('ctrl')
    const commandPressed = event.ctrlKey === true || event.metaKey === true
    if (command !== commandPressed) return false
    if (modifiers.has('shift') !== (event.shiftKey === true)) return false
    if (modifiers.has('alt') !== (event.altKey === true)) return false
    const eventKey = event.key.toLowerCase()
    return eventKey === key || (event.code ?? '').toLowerCase() === `key${key}`
  }

  const findMenuItem = (
    items: ShellMenuItem[],
    predicate: (item: ShellMenuItem) => boolean
  ): ShellMenuItem | undefined => {
    for (const item of items) {
      if (predicate(item)) return item
      const child = item.menu
        ? findMenuItem(item.menu.items, predicate)
        : undefined
      if (child) return child
    }
    return undefined
  }

  const menuEvents: Record<string, string> = {
    'new-repository': 'create-repository',
    preferences: 'show-preferences',
    find: 'find-text',
    'edit-select-all': 'select-all',
    'show-repository-list': 'choose-repository',
    'show-branches-list': 'show-branches',
    'show-worktrees-list': 'show-worktrees',
    about: 'show-about',
    'create-pull-request': 'open-pull-request',
  }
  const sameNameMenuEvents = new Set([
    'add-local-repository',
    'clone-repository',
    'show-changes',
    'show-history',
    'go-to-commit-message',
    'toggle-changes-filter',
    'increase-active-resizable-width',
    'decrease-active-resizable-width',
    'push',
    'pull',
    'fetch',
    'remove-repository',
    'view-repository-on-github',
    'open-in-shell',
    'open-working-directory',
    'open-external-editor',
    'open-with-external-editor',
    'create-issue-in-repository-on-github',
    'create-worktree',
    'show-repository-settings',
    'create-branch',
    'rename-branch',
    'delete-branch',
    'discard-all-changes',
    'stash-all-changes',
    'update-branch-with-contribution-target-branch',
    'compare-to-branch',
    'merge-branch',
    'squash-and-merge-branch',
    'rebase-branch',
    'compare-on-github',
    'branch-on-github',
    'preview-pull-request',
  ])

  const nativeProcess = () =>
    (globalThis as { process?: { getBuiltinModule?: (id: string) => unknown } })
      .process
  const execFile = async (
    file: string,
    args: string[]
  ): Promise<string | null | undefined> => {
    const cp = nativeProcess()?.getBuiltinModule?.('node:child_process') as
      | {
          execFile?: (
            file: string,
            args: string[],
            callback: (error: unknown, stdout: string) => void
          ) => void
        }
      | undefined
    if (!cp?.execFile) return undefined
    return new Promise(resolve => {
      cp.execFile?.(file, args, (error, stdout) => {
        if (error) {
          const missing =
            typeof error === 'object' &&
            error !== null &&
            Reflect.get(error, 'code') === 'ENOENT'
          resolve(missing ? undefined : null)
        } else {
          resolve(stdout.trim())
        }
      })
    })
  }
  const pickNativePath = async (options: unknown): Promise<string | null> => {
    if (!Reflect.get(window, '__GPUIJS_NATIVE__')) return null
    const properties = Array.isArray(
      (options as { properties?: unknown })?.properties
    )
      ? ((options as { properties: unknown[] }).properties as unknown[])
      : []
    const directory = properties.includes('openDirectory')
    const paths = Reflect.get(window, '__GPUIJS_PATHS__') as
      | Record<string, string>
      | undefined
    const home = paths?.home ?? '/tmp'
    const attempts: Array<[string, string[]]> = directory
      ? [
          ['kdialog', ['--getexistingdirectory', home]],
          ['zenity', ['--file-selection', '--directory']],
        ]
      : [
          ['kdialog', ['--getopenfilename', home]],
          ['zenity', ['--file-selection']],
        ]
    for (const [command, args] of attempts) {
      const result = await execFile(command, args)
      if (result !== undefined && result !== '') return result
      if (result === null) return null
    }
    return null
  }
  const openNativeExternal = async (value: string): Promise<boolean> => {
    if (!Reflect.get(window, '__GPUIJS_NATIVE__')) return false
    const result = await execFile('xdg-open', [value])
    return result !== null && result !== undefined
  }
  const saveNativePath = async (options: unknown): Promise<string | null> => {
    if (!Reflect.get(window, '__GPUIJS_NATIVE__')) return null
    const paths = Reflect.get(window, '__GPUIJS_PATHS__') as
      | Record<string, string>
      | undefined
    const home = paths?.home ?? '/tmp'
    for (const [command, args] of [
      ['kdialog', ['--getsavefilename', home]],
      ['zenity', ['--file-selection', '--save', '--confirm-overwrite']],
    ] as Array<[string, string[]]>) {
      const result = await execFile(command, args)
      if (result !== undefined && result !== '') return result
      if (result === null) return null
    }
    return null
  }

  const nativeWindow = () =>
    Reflect.get(window, '__GPUIJS_WINDOW__') as
      | {
          minimize?: () => void
          maximize?: () => void
          unmaximize?: () => void
          close?: () => void
          focus?: () => void
          setFullScreen?: (flag: boolean) => void
          isMaximized?: () => boolean
          isFullScreen?: () => boolean
        }
      | undefined

  const executeShellMenuItem = (id: string) => {
    const win = nativeWindow()
    if (id === 'toggle-full-screen' && win?.setFullScreen) {
      win.setFullScreen(!(win.isFullScreen?.() ?? false))
      return
    }
    if (id === 'quit' && Reflect.get(window, '__GPUIJS_NATIVE__')) {
      const process = (
        globalThis as { process?: { exit?: (code: number) => never } }
      ).process
      process?.exit?.(0)
    }
    if (
      Reflect.get(window, '__GPUIJS_NATIVE__') &&
      (id === 'zoom-in' || id === 'zoom-out' || id === 'zoom-reset')
    ) {
      stepGpuijsWindowZoom(
        id === 'zoom-in' ? 'in' : id === 'zoom-out' ? 'out' : 'reset'
      )
      return
    }
    const event =
      menuEvents[id] ?? (sameNameMenuEvents.has(id) ? id : undefined)
    if (event !== undefined) emitLocal('menu-event', event)
  }

  if (client.transportKind === 'ws') {
    document.addEventListener(
      'keydown',
      event => {
        if (event.repeat) return
        const item = findMenuItem(shellMenu.items, item => {
          if (
            item.enabled === false ||
            typeof item.accelerator !== 'string' ||
            item.accelerator === 'CmdOrCtrl+A'
          ) {
            return false
          }
          return acceleratorMatches(item.accelerator, event)
        })
        if (Reflect.get(window, '__GPUIJS_DEBUG_MENU__')) {
          console.log('[bridge] accelerator', event.key, item?.id ?? 'no-match')
        }
        if (item) {
          event.preventDefault()
          executeShellMenuItem(item.id)
        }
      },
      true
    )
  }

  const emitGpuijsUrl = (url: unknown) => {
    if (typeof url === 'string') {
      emitLocal('url-action', parseAppURL(url))
    }
  }
  const pendingGpuijsUrls = Reflect.get(window, '__GPUIJS_PENDING_URLS__')
  if (Array.isArray(pendingGpuijsUrls)) {
    setTimeout(() => pendingGpuijsUrls.forEach(emitGpuijsUrl), 1000)
  }
  const gpuijsUrlEvents = Reflect.get(window, '__GPUIJS_URL_EVENTS__') as
    | { on?: (event: string, listener: (url: string) => void) => void }
    | undefined
  gpuijsUrlEvents?.on?.('url', emitGpuijsUrl)

  const shim = {
    __transport: client.transportKind,
    invoke: async (channel: string, ...args: unknown[]) => {
      if (client.transportKind === 'none') {
        throw new Error(
          `[vite] bridge not attached — run via desktop-rs serve or the Tao/Wry shell`
        )
      }
      if (client.transportKind === 'ws') {
        // Browsers own their window and zoom state; these queries
        // must not be sent as repository RPCs to the Rust bridge.
        switch (channel) {
          case 'get-current-window-state': {
            const win = nativeWindow()
            if (!win) return undefined
            if (win.isFullScreen?.()) return 'full-screen'
            if (win.isMaximized?.()) return 'maximized'
            return 'normal'
          }
          case 'get-current-window-zoom-factor':
            return Reflect.get(window, '__GPUIJS_NATIVE__')
              ? windowZoomFactor
              : undefined
          case 'get-app-path':
            return BundleRoot
          case 'is-window-focused':
            return document.hasFocus()
          case 'get-guid':
          case 'save-guid': {
            const guid = Reflect.get(window, '__GPUIJS_GUID__')
            if (guid === undefined) break
            if (channel === 'get-guid') return guid.get()
            const [value] = args
            if (typeof value !== 'string') {
              throw new TypeError('Invalid statistics identifier')
            }
            return guid.save(value)
          }
          case 'get-path': {
            const [kind] = args
            const paths = Reflect.get(window, '__GPUIJS_PATHS__') as
              | Record<string, string>
              | undefined
            if (typeof kind === 'string' && paths?.[kind]) {
              return paths[kind]
            }
            // The loopback browser cannot enumerate the host profile. Use the
            // native harness value when present and a writable fallback otherwise.
            return paths?.home ?? '/tmp'
          }
          case 'should-use-dark-colors':
            return (
              window.matchMedia?.('(prefers-color-scheme: dark)').matches ??
              false
            )
          case 'write-clipboard-text': {
            const [text] = args
            if (typeof text !== 'string') {
              throw new TypeError('Clipboard text must be a string')
            }
            if (!navigator.clipboard?.writeText) {
              throw new Error('Clipboard access is unavailable')
            }
            return navigator.clipboard.writeText(text)
          }
          case 'show-open-dialog':
            return pickNativePath(args[0])
          case 'show-save-dialog':
            return saveNativePath(args[0])
          case 'show-item-in-folder': {
            const [value] = args
            if (typeof value !== 'string') return false
            const directory = value.replace(/\/[^/]*$/, '') || '/'
            return openNativeExternal(directory)
          }
          case 'move-to-trash': {
            const [value] = args
            if (typeof value !== 'string') {
              throw new TypeError('Invalid path for trash')
            }
            const result = await execFile('gio', ['trash', value])
            if (result === null || result === undefined) {
              throw new Error('Unable to move the repository to trash')
            }
            return undefined
          }
          case 'desktop.io.keychain-get':
            return client.request('keychain_get', args[0] ?? {})
          case 'desktop.io.keychain-set':
            return client.request('keychain_set', args[0] ?? {})
          case 'desktop.io.keychain-delete':
            return client.request('keychain_delete', args[0] ?? {})
          case 'open-external': {
            const [value] = args
            if (typeof value !== 'string') {
              return false
            }
            try {
              const url = new URL(value)
              if (!['http:', 'https:', 'mailto:'].includes(url.protocol)) {
                return false
              }
              if (await openNativeExternal(url.href)) {
                return true
              }
              window.open(url.href, '_blank', 'noopener,noreferrer')
              return true
            } catch {
              return false
            }
          }
          case 'check-for-updates':
            if (Reflect.get(window, '__GPUIJS_NATIVE__')) {
              queueMicrotask(() =>
                emitLocal('auto-updater-update-not-available')
              )
              return undefined
            }
            break
        }
      }
      // Only typed methods are implemented by the WebSocket bridge.
      const method = channel.startsWith('desktop.backend.')
        ? channel.slice('desktop.backend.'.length)
        : channel
      const [params] = args
      return client.request(method, params ?? {})
    },
    send: (channel: string, ...args: unknown[]) => {
      if (client.transportKind === 'ws') {
        if (channel === 'focus-window') {
          const win = nativeWindow()
          if (win?.focus) win.focus()
          else window.focus()
          return
        }
        if (channel === 'minimize-window') {
          nativeWindow()?.minimize?.()
          return
        }
        if (channel === 'maximize-window') {
          nativeWindow()?.maximize?.()
          return
        }
        if (channel === 'unmaximize-window') {
          nativeWindow()?.unmaximize?.()
          return
        }
        if (channel === 'close-window') {
          nativeWindow()?.close?.()
          return
        }
        if (channel === 'set-window-zoom-factor') {
          const [factor] = args
          if (
            Reflect.get(window, '__GPUIJS_NATIVE__') &&
            typeof factor === 'number' &&
            Number.isFinite(factor)
          ) {
            setGpuijsWindowZoomFactor(factor)
          }
          return
        }
        if (
          channel === 'quit-and-install-updates' &&
          Reflect.get(window, '__GPUIJS_NATIVE__')
        ) {
          return
        }
        if (channel === 'select-all-window-contents') {
          const active = document.activeElement
          if (
            active instanceof HTMLInputElement ||
            active instanceof HTMLTextAreaElement
          ) {
            active.select()
          } else {
            const target =
              active instanceof HTMLElement && active.isContentEditable
                ? active
                : document.body
            if (target) {
              window.getSelection()?.selectAllChildren(target)
            }
          }
          return
        }
        if (channel === 'get-app-menu') {
          shellMenu = cloneShellMenu()
          queueMicrotask(() => emitLocal('app-menu', shellMenu))
          return
        }
        if (channel === 'update-menu-state') {
          if (applyShellMenuState(args[0])) {
            emitLocal('app-menu', shellMenu)
          }
          return
        }
        if (channel === 'execute-menu-item-by-id') {
          const [id] = args
          if (typeof id === 'string') {
            const item = findMenuItem(
              shellMenu.items,
              candidate => candidate.id === id
            )
            if (item?.enabled !== false) executeShellMenuItem(id)
          }
          return
        }
        // Simplex over WS: fire-and-forget snapshot/preferences pushes are
        // server-driven; client sends are RPCs, so a stray `send` is a no-op.
        return
      }
      Reflect.get(window, 'ipc')?.postMessage?.(
        JSON.stringify({ channel, args })
      )
    },
    on: (channel: string, listener: (...args: unknown[]) => void) => {
      if (client.transportKind === 'ws') {
        let listeners = subscriptions.get(channel)
        if (!listeners) {
          listeners = new Map()
          subscriptions.set(channel, listeners)
        }
        if (!listeners.has(listener)) {
          listeners.set(
            listener,
            client.subscribe(channel, (...args) =>
              listener({ sender: null }, ...args)
            )
          )
        }
      }
      return Reflect.get(window, '__desktop')
    },
    removeListener: (
      channel: string,
      listener: (...args: unknown[]) => void
    ) => {
      const listeners = subscriptions.get(channel)
      listeners?.get(listener)?.()
      listeners?.delete(listener)
      if (listeners?.size === 0) {
        subscriptions.delete(channel)
      }
      return Reflect.get(window, '__desktop')
    },
    removeAllListeners: (channel?: string) => {
      for (const [event, listeners] of subscriptions) {
        if (channel !== undefined && channel !== event) {
          continue
        }
        for (const unsubscribe of listeners.values()) {
          unsubscribe()
        }
        subscriptions.delete(event)
      }
      return Reflect.get(window, '__desktop')
    },
    emit: () => {},
    resolve: () => {},
    // Exposed for `pendingLimitFromHealth` in `app/src/backend/client.ts`.
    pendingPromises: client.capabilities().max_pending,
  }
  Reflect.set(window, '__desktop', shim)

  // Prefer the WebSocket bridge when we are not in the Wry shell.
  if (client.transportKind === 'ws') {
    client
      .waitReady()
      .then(ready => {
        Reflect.set(shim, 'ready', ready)
        Reflect.set(shim, '__backendReady', true)
      })
      .catch(error => {
        console.warn('[vite] bridge WebSocket not ready', error)
      })
  }
}
