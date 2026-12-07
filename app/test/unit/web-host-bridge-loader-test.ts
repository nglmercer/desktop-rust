import { afterEach, describe, expect, it, vi } from 'vitest'

const listeners = vi.hoisted(
  () => new Map<string, Set<(...args: unknown[]) => void>>()
)
const request = vi.hoisted(() => vi.fn(async () => ({ code: 0 })))
vi.mock('../../src/backend/client', () => ({
  backend: () => ({
    transportKind: 'ws',
    capabilities: () => ({ cancel: true, max_pending: 32 }),
    waitReady: async () => ({ ready: true }),
    request,
    subscribe: (event: string, listener: (...args: unknown[]) => void) => {
      const set = listeners.get(event) ?? new Set()
      set.add(listener)
      listeners.set(event, set)
      return () => set.delete(listener)
    },
  }),
}))

interface IShim {
  invoke(channel: string, ...args: unknown[]): Promise<unknown>
  send(channel: string, ...args: unknown[]): void
  on(event: string, listener: (...args: unknown[]) => void): IShim
  removeListener(event: string, listener: (...args: unknown[]) => void): IShim
  removeAllListeners(event?: string): IShim
}

afterEach(() => {
  Reflect.deleteProperty(window, '__desktop')
  Reflect.deleteProperty(window, '__GPUIJS_NATIVE__')
  Reflect.deleteProperty(window, '__GPUIJS_PENDING_URLS__')
  Reflect.deleteProperty(window, '__GPUIJS_URL_EVENTS__')
  document.documentElement.style.removeProperty('zoom')
  localStorage.removeItem('zoom-factor')
  listeners.clear()
  request.mockClear()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
  vi.useRealTimers()
  vi.resetModules()
})

describe('loopback bridge event shim', () => {
  it('answers browser window queries locally and keeps typed operations on the bridge', async () => {
    vi.spyOn(document, 'hasFocus').mockReturnValue(true)
    vi.stubGlobal(
      'matchMedia',
      vi.fn(() => ({ matches: true }))
    )
    await import('../../src/web/host-bridge-loader')
    const shim = Reflect.get(window, '__desktop') as IShim
    await expect(
      shim.invoke('get-current-window-state')
    ).resolves.toBeUndefined()
    await expect(
      shim.invoke('get-current-window-zoom-factor')
    ).resolves.toBeUndefined()
    await expect(shim.invoke('get-app-path')).resolves.toBe('/__desktop_app__')
    await expect(shim.invoke('is-window-focused')).resolves.toBe(true)
    await expect(shim.invoke('should-use-dark-colors')).resolves.toBe(true)
    expect(window.matchMedia).toHaveBeenCalledWith(
      '(prefers-color-scheme: dark)'
    )
    expect(request).not.toHaveBeenCalled()
    await expect(
      shim.invoke('desktop.backend.path_exists', { path: '/tmp' })
    ).resolves.toEqual({ code: 0 })
    expect(request).toHaveBeenCalledWith('path_exists', { path: '/tmp' })
  })
  it('delivers subscriptions and removes exactly the requested listeners', async () => {
    await import('../../src/web/host-bridge-loader')
    const shim = Reflect.get(window, '__desktop') as IShim
    const first = vi.fn()
    const second = vi.fn()
    shim
      .on('repository_changed', first)
      .on('repository_changed', first)
      .on('repository_changed', second)
    for (const listener of listeners.get('repository_changed') ?? []) {
      listener({ root_id: 'one' })
    }
    expect(first).toHaveBeenCalledOnce()
    expect(first).toHaveBeenCalledWith({ sender: null }, { root_id: 'one' })
    expect(second).toHaveBeenCalledOnce()
    shim.removeListener('repository_changed', first)
    for (const listener of listeners.get('repository_changed') ?? []) {
      listener({ root_id: 'two' })
    }
    expect(first).toHaveBeenCalledOnce()
    expect(second).toHaveBeenCalledTimes(2)
    shim.removeAllListeners()
    expect(listeners.get('repository_changed')?.size).toBe(0)
  })
  it('requests browser focus for notification clicks', async () => {
    const focus = vi.spyOn(window, 'focus').mockImplementation(() => {})
    await import('../../src/web/host-bridge-loader')
    const shim = Reflect.get(window, '__desktop') as IShim
    shim.send('focus-window')
    expect(focus).toHaveBeenCalledOnce()
    expect(request).not.toHaveBeenCalled()
  })
  it('writes copy actions through the browser clipboard instead of the bridge', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText },
    })
    await import('../../src/web/host-bridge-loader')
    const shim = Reflect.get(window, '__desktop') as IShim
    await expect(
      shim.invoke('write-clipboard-text', 'hello')
    ).resolves.toBeUndefined()
    expect(writeText).toHaveBeenCalledWith('hello')
    expect(request).not.toHaveBeenCalled()
    writeText.mockRejectedValueOnce(new Error('permission denied'))
    await expect(shim.invoke('write-clipboard-text', 'hello')).rejects.toThrow(
      'permission denied'
    )
    await expect(shim.invoke('write-clipboard-text', 1)).rejects.toThrow(
      'Clipboard text must be a string'
    )
    Reflect.deleteProperty(navigator, 'clipboard')
    await expect(shim.invoke('write-clipboard-text', 'hello')).rejects.toThrow(
      'Clipboard access is unavailable'
    )
  })
  it('opens safe external links locally and rejects unsupported URLs', async () => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null)
    await import('../../src/web/host-bridge-loader')
    const shim = Reflect.get(window, '__desktop') as IShim
    await expect(
      shim.invoke('open-external', 'https://github.com/')
    ).resolves.toBe(true)
    expect(open).toHaveBeenCalledWith(
      'https://github.com/',
      '_blank',
      'noopener,noreferrer'
    )
    await expect(
      shim.invoke('open-external', 'mailto:test@example.com')
    ).resolves.toBe(true)
    await expect(
      shim.invoke('open-external', 'javascript:alert(1)')
    ).resolves.toBe(false)
    await expect(shim.invoke('open-external', '/relative')).resolves.toBe(false)
    await expect(shim.invoke('open-external', 1)).resolves.toBe(false)
    expect(open).toHaveBeenCalledTimes(2)
    expect(request).not.toHaveBeenCalled()
    open.mockImplementationOnce(() => {
      throw new Error('blocked')
    })
    await expect(
      shim.invoke('open-external', 'https://github.com/')
    ).resolves.toBe(false)
  })
  it.each(['input', 'textarea'] as const)(
    'selects all text in a focused %s',
    async tag => {
      const input = document.createElement(tag)
      input.value = 'hello world'
      document.body.append(input)
      input.focus()
      await import('../../src/web/host-bridge-loader')
      const shim = Reflect.get(window, '__desktop') as IShim
      shim.send('select-all-window-contents')
      expect(input.selectionStart).toBe(0)
      expect(input.selectionEnd).toBe(input.value.length)
      expect(request).not.toHaveBeenCalled()
      input.remove()
    }
  )
  it('selects the focused editable contents', async () => {
    const editable = document.createElement('div')
    editable.setAttribute('contenteditable', 'true')
    editable.tabIndex = 0
    editable.textContent = 'editable text'
    Object.defineProperty(editable, 'isContentEditable', { value: true })
    document.body.append(editable)
    editable.focus()
    await import('../../src/web/host-bridge-loader')
    const shim = Reflect.get(window, '__desktop') as IShim
    shim.send('select-all-window-contents')
    expect(window.getSelection()?.toString()).toBe('editable text')
    expect(request).not.toHaveBeenCalled()
    editable.remove()
  })
  const findMenuItem = (items: any[], id: string): any => {
    for (const item of items) {
      if (item.id === id) return item
      const child = item.menu ? findMenuItem(item.menu.items, id) : undefined
      if (child) return child
    }
    return undefined
  }

  it('serves and updates a local application menu over the loopback bridge', async () => {
    await import('../../src/web/host-bridge-loader')
    const shim = Reflect.get(window, '__desktop') as IShim
    const onAppMenu = vi.fn()
    shim.on('app-menu', onAppMenu)
    shim.send('get-app-menu')
    await Promise.resolve()
    expect(onAppMenu).toHaveBeenCalledOnce()
    const menu = onAppMenu.mock.calls[0][1]
    expect(menu.type).toBe('menu')
    expect(findMenuItem(menu.items, 'open-working-directory')).toMatchObject({
      enabled: true,
    })
    shim.send('update-menu-state', [
      { id: 'push', state: { enabled: false } },
      { id: 'missing-menu-item', state: { enabled: false } },
    ])
    expect(onAppMenu).toHaveBeenCalledTimes(2)
    const updated = onAppMenu.mock.calls[1][1]
    expect(findMenuItem(updated.items, 'push')).toMatchObject({
      enabled: false,
    })
    expect(findMenuItem(updated.items, 'open-working-directory')).toMatchObject(
      {
        enabled: true,
      }
    )
    shim.send('update-menu-state', [{ id: 'push', state: { enabled: false } }])
    expect(onAppMenu).toHaveBeenCalledTimes(2)
  })

  it('translates executable menu items into renderer menu events', async () => {
    await import('../../src/web/host-bridge-loader')
    const shim = Reflect.get(window, '__desktop') as IShim
    const onMenuEvent = vi.fn()
    shim.on('menu-event', onMenuEvent)
    shim.send('execute-menu-item-by-id', 'open-working-directory')
    expect(onMenuEvent).toHaveBeenCalledWith(
      { sender: null },
      'open-working-directory'
    )
    shim.send('execute-menu-item-by-id', 'new-repository')
    expect(onMenuEvent).toHaveBeenLastCalledWith(
      { sender: null },
      'create-repository'
    )
    shim.send('execute-menu-item-by-id', 'not-a-menu-item')
    expect(onMenuEvent).toHaveBeenCalledTimes(2)
  })

  it('uses native harness path values for shell path queries', async () => {
    Reflect.set(window, '__GPUIJS_PATHS__', {
      home: '/home/native',
      documents: '/home/native/Documents',
    })
    await import('../../src/web/host-bridge-loader')
    const shim = Reflect.get(window, '__desktop') as IShim
    await expect(shim.invoke('get-path', 'documents')).resolves.toBe(
      '/home/native/Documents'
    )
    await expect(shim.invoke('get-path', 'downloads')).resolves.toBe(
      '/home/native'
    )
    expect(request).not.toHaveBeenCalled()
    Reflect.deleteProperty(window, '__GPUIJS_PATHS__')
  })

  it('executes enabled local menu accelerators from keydown events', async () => {
    await import('../../src/web/host-bridge-loader')
    const shim = Reflect.get(window, '__desktop') as IShim
    const onMenuEvent = vi.fn()
    shim.on('menu-event', onMenuEvent)
    document.dispatchEvent(
      new KeyboardEvent('keydown', {
        key: 'n',
        ctrlKey: true,
        bubbles: true,
        cancelable: true,
      })
    )
    expect(onMenuEvent).toHaveBeenCalledWith(
      { sender: null },
      'create-repository'
    )
    document.dispatchEvent(
      new KeyboardEvent('keydown', {
        key: 'n',
        ctrlKey: true,
        shiftKey: true,
        bubbles: true,
        cancelable: true,
      })
    )
    expect(onMenuEvent).toHaveBeenLastCalledWith(
      { sender: null },
      'create-branch'
    )
  })

  it('applies and reports native page zoom without a menu round trip', async () => {
    localStorage.setItem('zoom-factor', '1.25')
    Reflect.set(window, '__GPUIJS_NATIVE__', true)
    const setProperty = vi.spyOn(document.documentElement.style, 'setProperty')
    const lastZoom = () =>
      setProperty.mock.calls.filter(([name]) => name === 'zoom').at(-1)?.[1]
    await import('../../src/web/host-bridge-loader')
    const shim = Reflect.get(window, '__desktop') as IShim
    const onZoom = vi.fn()
    const onMenuEvent = vi.fn()
    shim.on('zoom-factor-changed', onZoom)
    shim.on('menu-event', onMenuEvent)

    expect(lastZoom()).toBe('1.25')
    await expect(shim.invoke('get-current-window-zoom-factor')).resolves.toBe(
      1.25
    )

    shim.send('set-window-zoom-factor', 1.5)
    expect(lastZoom()).toBe('1.5')
    expect(onZoom).toHaveBeenLastCalledWith({ sender: null }, 1.5)

    shim.send('execute-menu-item-by-id', 'zoom-in')
    expect(lastZoom()).toBe('1.75')
    shim.send('execute-menu-item-by-id', 'zoom-out')
    expect(lastZoom()).toBe('1.5')
    shim.send('execute-menu-item-by-id', 'zoom-reset')
    expect(lastZoom()).toBe('1')
    expect(onMenuEvent).not.toHaveBeenCalled()

    shim.send('set-window-zoom-factor', 5)
    expect(lastZoom()).toBe('2')
  })

  it('reports updates unavailable and ignores install requests in the native Linux prototype', async () => {
    Reflect.set(window, '__GPUIJS_NATIVE__', true)
    await import('../../src/web/host-bridge-loader')
    const shim = Reflect.get(window, '__desktop') as IShim
    const onUpdateNotAvailable = vi.fn()
    shim.on('auto-updater-update-not-available', onUpdateNotAvailable)

    await expect(
      shim.invoke('check-for-updates', 'https://example.com/update')
    ).resolves.toBeUndefined()
    await new Promise<void>(resolve => queueMicrotask(resolve))
    expect(onUpdateNotAvailable).toHaveBeenCalledWith({ sender: null })
    shim.send('quit-and-install-updates')
    expect(request).not.toHaveBeenCalled()
  })

  it('parses and emits native deep links after startup', async () => {
    Reflect.set(window, '__GPUIJS_NATIVE__', true)
    Reflect.set(window, '__GPUIJS_PENDING_URLS__', [
      'x-github-desktop-dev-auth://oauth?code=test-code&state=test-state',
    ])
    vi.useFakeTimers()
    await import('../../src/web/host-bridge-loader')
    const shim = Reflect.get(window, '__desktop') as IShim
    const onUrlAction = vi.fn()
    shim.on('url-action', onUrlAction)

    vi.advanceTimersByTime(1000)
    expect(onUrlAction).toHaveBeenCalledWith(
      { sender: null },
      { name: 'oauth', code: 'test-code', state: 'test-state' }
    )
  })

  it('parses and emits forwarded native deep links', async () => {
    Reflect.set(window, '__GPUIJS_NATIVE__', true)
    const listeners: Array<(url: string) => void> = []
    Reflect.set(window, '__GPUIJS_URL_EVENTS__', {
      on: (_event: string, listener: (url: string) => void) =>
        listeners.push(listener),
    })
    await import('../../src/web/host-bridge-loader')
    const shim = Reflect.get(window, '__desktop') as IShim
    const onUrlAction = vi.fn()
    shim.on('url-action', onUrlAction)

    listeners[0](
      'x-github-desktop-dev-auth://openrepo/https%3A%2F%2Fgithub.com%2Fdesktop%2Fdesktop'
    )
    expect(onUrlAction).toHaveBeenCalledWith(
      { sender: null },
      expect.objectContaining({ name: 'open-repository-from-url' })
    )
  })

  it('selects the document contents when no editable element is focused', async () => {
    document.body.textContent = 'page text'
    await import('../../src/web/host-bridge-loader')
    const shim = Reflect.get(window, '__desktop') as IShim
    shim.send('select-all-window-contents')
    expect(window.getSelection()?.toString()).toBe('page text')
    expect(request).not.toHaveBeenCalled()
    document.body.textContent = ''
  })
})
