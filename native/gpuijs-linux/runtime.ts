import { existsSync } from 'node:fs'
import { createRequire } from 'node:module'
import path from 'node:path'
import { pathToFileURL } from 'node:url'

interface IWindowOptions {
  readonly width: number
  readonly height: number
  readonly title: string
}

/** The window controls used by the desktop renderer. */
export interface IGpuijsWindow {
  minimize(): void
  maximize(): void
  unmaximize(): void
  close(): void
  focus(): void
  setFullScreen(flag: boolean): void
  isMaximized(): boolean
  isFullScreen(): boolean
}

interface IRuntimeOptions {
  readonly checkout?: string
  readonly embeddedBundle?: string
  readonly defaultCheckout: string
}

interface IRuntimePaths {
  readonly entry: string
  readonly environment?: string
}

const windowMethods = [
  'minimize',
  'maximize',
  'unmaximize',
  'close',
  'focus',
  'setFullScreen',
  'isMaximized',
  'isFullScreen',
] as const satisfies ReadonlyArray<keyof IGpuijsWindow>

/** Resolve the public GPUiJS exports from a checkout or the host's bundle. */
export function resolveGpuijsRuntime({
  checkout,
  embeddedBundle,
  defaultCheckout,
}: IRuntimeOptions): IRuntimePaths {
  if (!checkout && embeddedBundle) {
    return { entry: path.resolve(embeddedBundle) }
  }

  const manifest = path.resolve(checkout || defaultCheckout, 'js/package.json')
  if (!existsSync(manifest)) {
    throw new Error(`GPUiJS package manifest not found at ${manifest}`)
  }

  const resolve = createRequire(manifest).resolve
  return {
    environment: resolve('@gpuijs/core/env'),
    entry: resolve('@gpuijs/core'),
  }
}

/** Initialize the environment and return a validated native window factory. */
export async function loadGpuijsWindow(runtime: IRuntimeOptions) {
  const { entry, environment } = resolveGpuijsRuntime(runtime)
  if (environment) {
    await import(pathToFileURL(environment).href)
  }

  const module: unknown = await import(pathToFileURL(entry).href)
  const candidate =
    typeof module === 'object' && module !== null && 'measureElements' in module
      ? module.measureElements
      : undefined
  return {
    createWindow: validateWindowModule(module, entry),
    measureElements:
      typeof candidate === 'function'
        ? (elements: readonly Element[]): readonly DOMRect[] =>
            candidate(elements)
        : undefined,
  }
}

/** Check the runtime export and validate each window it creates. */
export function validateWindowModule(module: unknown, entry: string) {
  if (
    typeof module !== 'object' ||
    module === null ||
    !('Window' in module) ||
    typeof module.Window !== 'function'
  ) {
    throw new Error(`GPUiJS runtime at ${entry} does not export Window`)
  }

  const Window = module.Window
  return (options: IWindowOptions): IGpuijsWindow => {
    const window: unknown = Reflect.construct(Window, [options])
    if (!isGpuijsWindow(window)) {
      throw new Error(
        `GPUiJS Window at ${entry} is missing the desktop window API`
      )
    }
    return window
  }
}

function isGpuijsWindow(window: unknown): window is IGpuijsWindow {
  return (
    typeof window === 'object' &&
    window !== null &&
    windowMethods.every(
      method => typeof Reflect.get(window, method) === 'function'
    )
  )
}
