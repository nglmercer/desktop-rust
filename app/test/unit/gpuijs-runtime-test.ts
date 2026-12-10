import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { describe, expect, it } from 'vitest'
import {
  validateWindowModule,
  resolveGpuijsRuntime,
} from '../../../native/gpuijs-linux/runtime'
import { parseAppUrls } from '../../../native/gpuijs-linux/validation'

describe('GPUiJS Linux harness', () => {
  it('resolves modular public exports and lets a checkout override an embedded bundle', async () => {
    const checkout = await mkdtemp(path.join(tmpdir(), 'desktop-gpuijs-'))
    try {
      const js = path.join(checkout, 'js')
      const entry = path.join(js, 'adapters', 'index.ts')
      const environment = path.join(js, 'platform', 'env.ts')
      await mkdir(path.dirname(entry), { recursive: true })
      await mkdir(path.dirname(environment), { recursive: true })
      await writeFile(entry, 'export {}')
      await writeFile(environment, 'export {}')
      await writeFile(
        path.join(js, 'package.json'),
        JSON.stringify({
          name: '@gpuijs/core',
          type: 'module',
          exports: { '.': './adapters/index.ts', './env': './platform/env.ts' },
        })
      )

      const embeddedBundle = path.join(checkout, 'bundle.js')
      expect(
        resolveGpuijsRuntime({
          checkout,
          embeddedBundle,
          defaultCheckout: '/unused',
        })
      ).toEqual({ entry, environment })
      expect(resolveGpuijsRuntime({ defaultCheckout: checkout })).toEqual({
        entry,
        environment,
      })
      expect(
        resolveGpuijsRuntime({ embeddedBundle, defaultCheckout: '/unused' })
      ).toEqual({ entry: embeddedBundle })
    } finally {
      await rm(checkout, { recursive: true, force: true })
    }
  })

  it('reports incompatible runtime exports and window instances', async () => {
    expect(() => validateWindowModule({}, 'bundle.mjs')).toThrow(
      'bundle.mjs does not export Window'
    )

    const createWindow = validateWindowModule(
      { Window: class {} },
      'bundle.mjs'
    )
    expect(() =>
      createWindow({ width: 1180, height: 760, title: 'Fixture' })
    ).toThrow('missing the desktop window API')
  })

  it('accepts only supported desktop URLs from callback payloads', async () => {
    const production = 'x-github-desktop-auth://oauth'
    const development = 'x-github-desktop-dev-auth://oauth'
    expect(
      parseAppUrls(
        JSON.stringify([production, 42, 'https://example.test/', development])
      )
    ).toEqual([production, development])
    expect(parseAppUrls(JSON.stringify({ url: production }))).toEqual([])
    expect(() => parseAppUrls('[')).toThrow(SyntaxError)
  })
})
