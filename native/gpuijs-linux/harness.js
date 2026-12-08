import { EventEmitter } from 'node:events'
import {
  chmodSync,
  existsSync,
  mkdirSync,
  readFileSync,
  unlinkSync,
  writeFileSync,
} from 'node:fs'
import net from 'node:net'
import path from 'node:path'
import { pathToFileURL } from 'node:url'

const root = path.resolve(
  path.dirname(new URL(import.meta.url).pathname),
  '../..'
)
const dist = path.join(root, 'out/vite-dist')
const gpuijsRepo = process.env.GPUIJS_REPO ?? path.resolve(root, '../gpuijs')
const moduleAt = (...parts) => pathToFileURL(path.join(...parts)).href
const html = readFileSync(path.join(dist, 'index.html'), 'utf8')
const entry = html.match(/<script[^>]+src="\.\/(assets\/[^"]+\.js)"/)?.[1]
const css = html.match(/<link[^>]+href="\.\/(assets\/[^"]+\.css)"/)?.[1]
if (!entry || !existsSync(path.join(dist, entry)))
  throw new Error(`renderer entry not found in ${dist}`)
if (css) process.env.GPUIJS_CSS ??= path.join(dist, css)
process.env.GPUIJS_PUBLIC ??= dist
process.env.GPUIJS_APP_NAME ??= 'GitHub Desktop'

process.env.GPUIJS_DATA_DIR ??= path.join(
  process.env.HOME ?? '/tmp',
  '.local/share/gpuijs-desktop'
)

const appUrlSchemes = ['x-github-desktop-auth:', 'x-github-desktop-dev-auth:']
const initialUrls = [
  ...(process.env.GPUIJS_APP_URL ? [process.env.GPUIJS_APP_URL] : []),
  ...(process.argv ?? []).slice(2),
].filter(value => appUrlSchemes.some(scheme => value.startsWith(scheme)))
const runtimeDir = process.env.XDG_RUNTIME_DIR ?? '/tmp'
const uid = process.getuid?.() ?? 'user'
const urlSocket = path.join(runtimeDir, `gpuijs-desktop-${uid}.sock`)
const urlEvents = new EventEmitter()
globalThis.__GPUIJS_PENDING_URLS__ = initialUrls
globalThis.__GPUIJS_URL_EVENTS__ = urlEvents

const forwardIfRunning = async () => {
  if (!existsSync(urlSocket)) return false
  return new Promise(resolve => {
    let connected = false
    let finished = false
    const finish = forwarded => {
      if (!finished) {
        finished = true
        resolve(forwarded)
      }
    }
    const socket = net.createConnection(urlSocket)
    const fail = () => {
      socket.destroy()
      try {
        unlinkSync(urlSocket)
      } catch {}
      finish(false)
    }
    socket.setTimeout(750, () => {
      if (connected) {
        // The payload is already written; a busy first-instance event loop does
        // not need to acknowledge it before this instance exits.
        socket.destroy()
        finish(true)
      } else {
        fail()
      }
    })
    socket.once('error', fail)
    socket.once('connect', () => {
      connected = true
      socket.end(JSON.stringify(initialUrls))
      socket.once('close', () => finish(true))
    })
  })
}
if (await forwardIfRunning()) {
  console.log('[harness] forwarded launch URLs to the running instance')
  process.exit(0)
}
const urlServer = net.createServer(socket => {
  let text = ''
  socket.on('data', chunk => {
    text += chunk
    if (text.length > 64 * 1024) {
      socket.destroy()
      text = ''
      return
    }
    try {
      const urls = JSON.parse(text)
      socket.end('ok')
      if (Array.isArray(urls)) {
        for (const url of urls) urlEvents.emit('url', url)
      }
    } catch {
      // A large payload can arrive in more than one chunk.
    }
  })
})
urlServer.listen(urlSocket)
urlServer.unref?.()
process.once('exit', () => {
  try {
    unlinkSync(urlSocket)
  } catch {}
})
let Window
if (!process.env.GPUIJS_REPO && process.env.GPUIJS_EMBEDDED_BUNDLE) {
  Window = (await import(moduleAt(process.env.GPUIJS_EMBEDDED_BUNDLE))).Window
} else {
  await import(moduleAt(gpuijsRepo, 'js/src/env.js'))
  Window = (await import(moduleAt(gpuijsRepo, 'js/src/index.js'))).Window
}
if (process.env.GPUIJS_DEBUG_LISTENERS) {
  const add = document.addEventListener.bind(document)
  document.addEventListener = (type, listener, options) => {
    console.log('[harness] document listener', type, options)
    return add(type, listener, options)
  }
}
const desktopPort = process.env.GPUIJS_DESKTOP_PORT ?? '9418'
location.href = `http://127.0.0.1:${desktopPort}/#token=${process.env.GPUIJS_DESKTOP_TOKEN ?? ''}`
const home = process.env.HOME ?? '/tmp'
const documents = path.join(home, 'Documents')
globalThis.__GPUIJS_NATIVE__ = true
globalThis.__GPUIJS_DEBUG_MENU__ = Boolean(process.env.GPUIJS_DEBUG_MENU)
globalThis.__GPUIJS_PATHS__ = {
  home,
  documents: existsSync(documents) ? documents : home,
  downloads: existsSync(path.join(home, 'Downloads'))
    ? path.join(home, 'Downloads')
    : home,
  desktop: existsSync(path.join(home, 'Desktop'))
    ? path.join(home, 'Desktop')
    : home,
  temp: '/tmp',
}
if (process.env.GPUIJS_HOOK_TEST && process.env.GPUIJS_AUTOPILOT_REPO) {
  const repo = process.env.GPUIJS_AUTOPILOT_REPO
  const hooks = path.join(repo, '.git/hooks')
  mkdirSync(hooks, { recursive: true })
  const hook = path.join(hooks, 'pre-commit')
  writeFileSync(
    hook,
    '#!/bin/sh\necho "gpuijs hook output line one"\nsleep 2\nprintf "\\033[31mgpuijs red hook failure\\033[0m\\n"\nsleep 2\necho "gpuijs hook output line three"\nexit 1\n'
  )
  chmodSync(hook, 0o755)
  writeFileSync(
    path.join(repo, 'hook-output.txt'),
    `xterm hook validation ${Date.now()}\n`
  )
}

globalThis.__GPUIJS_WINDOW__ = new Window({
  width: 1180,
  height: 760,
  title: 'GitHub Desktop (gpuijs native)',
})

process.on('uncaughtException', error =>
  console.error('[harness] uncaught', error)
)
process.on('unhandledRejection', error =>
  console.error('[harness] unhandled', error)
)
if (process.env.GPUIJS_DEBUG_KEYS) {
  document.addEventListener(
    'keydown',
    event =>
      console.log(
        '[harness] keydown',
        JSON.stringify({
          key: event.key,
          ctrl: event.ctrlKey,
          shift: event.shiftKey,
          alt: event.altKey,
          meta: event.metaKey,
          target: event.target?.tag ?? event.target?.tagName,
        })
      ),
    true
  )
}
if (process.env.GPUIJS_DEBUG_HOVER) {
  for (const type of ['mouseover', 'mouseout', 'mousemove']) {
    document.addEventListener(
      type,
      event => {
        const target = event.target
        const text = `${target?.tag ?? target?.tagName ?? ''}.${target?.className ?? ''}`
        if (type !== 'mousemove' || text.includes('menu')) {
          console.log('[harness]', type, text)
        }
      },
      true
    )
  }
}
if (process.env.GPUIJS_DEBUG_EVENTS) {
  for (const type of ['input', 'change']) {
    document.addEventListener(
      type,
      event =>
        console.log(
          '[harness]',
          type,
          event.target?.type,
          JSON.stringify(event.target?.value),
          Object.keys(event.target ?? {})
            .filter(k => k.startsWith('__react'))
            .map(k => `${k}:${typeof event.target[k]?.onChange}`)
        ),
      true
    )
  }
}

document.documentElement.classList?.add('gpuijs-native')
document.body?.classList?.add('gpuijs-native')
const container = document.createElement('div')
container.id = 'desktop-app-container'
document.body.appendChild(container)
if (process.env.GPUIJS_SIDE_BY_SIDE) {
  localStorage.setItem('show-side-by-side-diff', 'true')
}
if (process.env.GPUIJS_CUSTOM_EDITOR) {
  localStorage.setItem('use-custom-editor', '1')
  localStorage.setItem(
    'custom-editor',
    JSON.stringify({
      path: process.env.GPUIJS_CUSTOM_EDITOR,
      arguments: '%TARGET_PATH%',
    })
  )
}

await import(moduleAt(dist, entry))

if (process.env.GPUIJS_VALIDATE_SHELL) {
  const shim = Reflect.get(window, '__desktop')
  shim?.on('url-action', (_sender, action) =>
    console.log('[harness] url action validation', JSON.stringify(action))
  )
}

if (process.env.GPUIJS_AUTOPILOT_REPO) {
  const sleep = ms => new Promise(resolve => setTimeout(resolve, ms))
  const all = selector => [...document.querySelectorAll(selector)]
  const byText = (selector, text) =>
    all(selector).find(el => el.textContent?.includes(text))
  const waitFor = async (fn, label) => {
    for (let i = 0; i < 100; i++) {
      const value = fn()
      if (value) return value
      await sleep(100)
    }
    throw new Error(`autopilot timed out waiting for ${label}`)
  }
  const clickText = async (selector, text) => {
    const el = await waitFor(
      () => byText(selector, text),
      `${selector}: ${text}`
    )
    el.click()
    await sleep(250)
  }
  ;(async () => {
    await clickText('button, a', 'Skip this step')
    await clickText('button', 'Finish')
    await clickText('button', 'Add an Existing Repository')
    const input = await waitFor(
      () =>
        all('input').find(
          el =>
            el.props?.placeholder === 'repository path' ||
            el.getAttribute?.('placeholder') === 'repository path'
        ),
      'repository path input'
    )
    input.value = process.env.GPUIJS_AUTOPILOT_REPO
    input.dispatchEvent(new Event('input', { bubbles: true, cancelable: true }))
    await sleep(250)
    await clickText('button', 'Add repository')
    console.log('[harness] autopilot repository submission complete')
    if (process.env.GPUIJS_VALIDATE_SHELL) {
      const shim = Reflect.get(window, '__desktop')
      if (!shim) throw new Error('desktop shim missing for shell validation')
      const probe = document.createElement('div')
      probe.style.width = '100px'
      probe.style.height = '20px'
      probe.style.position = 'fixed'
      probe.style.left = '-200px'
      probe.style.top = '0'
      document.body.appendChild(probe)
      await sleep(500)
      const before = probe.getBoundingClientRect().width
      shim.send('set-window-zoom-factor', 1.5)
      await sleep(700)
      const zoomed = probe.getBoundingClientRect().width
      const reported = await shim.invoke('get-current-window-zoom-factor')
      shim.send('execute-menu-item-by-id', 'zoom-reset')
      await sleep(700)
      const reset = probe.getBoundingClientRect().width
      document.documentElement.style.setProperty('zoom', '1.5')
      await sleep(700)
      const directZoomed = probe.getBoundingClientRect().width
      document.documentElement.style.removeProperty('zoom')
      await sleep(700)
      const directReset = probe.getBoundingClientRect().width
      console.log(
        '[harness] zoom validation',
        JSON.stringify({
          before,
          zoomed,
          reported,
          reset,
          zoomStyle: document.documentElement.style.getPropertyValue('zoom'),
          directZoomed,
          directReset,
          native: Reflect.get(window, '__GPUIJS_NATIVE__') === true,
          transport: shim.__transport,
          rootStyleShared:
            document.documentElement.style === document.body.parentNode?.style,
        })
      )
      probe.remove()

      const mask = document.createElement('div')
      mask.style.width = '100px'
      mask.style.height = '100px'
      mask.style.position = 'fixed'
      mask.style.left = '20px'
      mask.style.top = '20px'
      mask.style.zIndex = '10000'
      mask.style.backgroundColor = 'red'
      mask.style.setProperty(
        'mask-image',
        "url(\"data:image/svg+xml;utf8,<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 100 100'><path d='M0 0 L100 0 L0 100 Z'/></svg>\")"
      )
      document.body.appendChild(mask)
      await sleep(700)
      const maskRect = mask.getBoundingClientRect()
      console.log(
        '[harness] mask validation',
        JSON.stringify({
          width: maskRect.width,
          height: maskRect.height,
          mask: mask.style.getPropertyValue('mask-image').slice(0, 48),
        })
      )
    }
    if (process.env.GPUIJS_HOOK_TEST) {
      const summary = await waitFor(
        () =>
          document.querySelector('.summary-field input, input.summary-field'),
        'commit summary input'
      )
      await waitFor(
        () => document.querySelector('.commit-button') && summary,
        'commit form'
      )
      summary.value = 'Validate xterm hook output'
      summary.dispatchEvent(
        new Event('input', { bubbles: true, cancelable: true })
      )
      await sleep(1000)
      const commit = await waitFor(
        () =>
          all('.commit-button, button').find(
            el => el.className?.includes('commit-button') && !el.disabled
          ),
        'enabled commit button'
      )
      commit.click()
      const progressButton = await waitFor(
        () => document.querySelector('.commit-progress button'),
        'commit progress terminal button'
      )
      progressButton.click()
      let terminal = null
      try {
        terminal = await waitFor(
          () => document.querySelector('.xterm'),
          'hook failure xterm'
        )
      } catch (error) {
        const dialog = document.querySelector(
          '#hook-failed-dialog, dialog, [role="dialog"]'
        )
        const nativeFallback = dialog?.textContent?.includes(
          'Ignoring an individual failed hook is not supported by the native backend'
        )
        console.log(
          '[harness] xterm hook validation',
          JSON.stringify({
            found: false,
            backendHookDialogMissing: nativeFallback === true,
            fallback: dialog?.textContent?.slice(0, 300),
          })
        )
        if (nativeFallback) return
        throw error
      }
      await sleep(5000)
      const text = terminal.textContent ?? ''
      console.log(
        '[harness] xterm hook validation',
        JSON.stringify({
          found: true,
          redFailure: text.includes('gpuijs red hook failure'),
          lineOne: text.includes('gpuijs hook output line one'),
          lineThree: text.includes('gpuijs hook output line three'),
          textLength: text.length,
        })
      )
      if (process.env.GPUIJS_HOOK_IGNORE || process.env.GPUIJS_HOOK_ABORT) {
        const aborting = Boolean(process.env.GPUIJS_HOOK_ABORT)
        const dialog = await waitFor(
          () => document.querySelector('#hook-failed-dialog'),
          'interactive hook failure dialog'
        )
        const buttonText = aborting ? 'Abort' : 'Ignore and Continue'
        const decision = await waitFor(
          () =>
            [...dialog.querySelectorAll('button')].find(button =>
              button.textContent?.includes(buttonText)
            ),
          `${buttonText} hook button`
        )
        decision.click()
        await sleep(5000)
        console.log(
          `[harness] hook ${aborting ? 'abort' : 'ignore'} validation`,
          JSON.stringify({
            clicked: true,
            hookDialogOpen: Boolean(
              document.querySelector('#hook-failed-dialog')
            ),
            genericError: document.body.textContent?.includes(
              'Commit outcome may be uncertain'
            ),
          })
        )
      }
    }
    if (process.env.GPUIJS_DEBUG_MENU) {
      await sleep(1000)
      console.log(
        '[harness] menubar',
        document.getElementById('app-menu-bar')?.outerHTML
      )
      for (const q of [
        '#app-menu-bar',
        '#app-menu-bar .toolbar-dropdown',
        '#app-menu-bar button',
        '#app-menu-bar .menu-item',
        '#app-menu-bar .label',
      ]) {
        const n = document.querySelector(q)
        const r = n?.getBoundingClientRect()
        console.log(
          '[harness] menurect',
          q,
          r?.x,
          r?.y,
          r?.width,
          r?.height,
          n?.rect?.width,
          n?.rect?.height
        )
      }
      let parent = document.getElementById('app-menu-bar')?.parentNode
      for (let i = 0; parent && i < 5; i++, parent = parent.parentNode)
        console.log(
          '[harness] menuparent',
          i,
          parent.tagName,
          parent.className,
          parent.outerHTML?.slice(0, 300)
        )
      console.log(
        '[harness] titlebar',
        document.querySelector('.title-bar')?.outerHTML
      )
    }
  })().catch(error => console.error('[harness] autopilot failed', error))
}
