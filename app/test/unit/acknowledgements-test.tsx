import * as React from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { act } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'

const readNotices = vi.hoisted(() => vi.fn())
vi.mock('../../src/ui/add-repository/bundled-templates', () => ({
  readBundledTemplate: readNotices,
}))
vi.mock('../../src/ui/lib/link-button', () => ({
  LinkButton: (props: React.PropsWithChildren<{ uri?: string }>) => (
    <a href={props.uri}>{props.children}</a>
  ),
}))
vi.mock('../../src/ui/dialog', () => ({
  Dialog: (props: React.PropsWithChildren<{}>) => <div>{props.children}</div>,
  DialogContent: (props: React.PropsWithChildren<{}>) => (
    <div>{props.children}</div>
  ),
  DefaultDialogFooter: () => null,
}))

import { Acknowledgements } from '../../src/ui/acknowledgements/acknowledgements'

describe('acknowledgements', () => {
  let root: HTMLDivElement | undefined
  let reactRoot: Root | undefined
  afterEach(async () => {
    if (reactRoot) {
      await act(async () => reactRoot?.unmount())
      reactRoot = undefined
    }
    if (root) {
      root.remove()
      root = undefined
    }
    readNotices.mockReset()
  })

  const render = async () => {
    const container = document.createElement('div')
    root = container
    document.body.appendChild(container)
    reactRoot = createRoot(container)
    await act(async () => {
      reactRoot?.render(
        <Acknowledgements applicationVersion="1" onDismissed={() => {}} />
      )
    })
  }

  it('shows Desktop separately and retains the first alphabetic dependency', async () => {
    readNotices.mockResolvedValue(
      JSON.stringify({
        '@example/first@1': { license: 'MIT' },
        'desktop@1': { sourceText: 'Desktop license' },
        'z-last@1': { license: 'ISC' },
      })
    )
    await render()
    expect(readNotices).toHaveBeenCalledWith('static/licenses.json')
    expect(root?.textContent).toContain('Desktop license')
    expect(root?.textContent).toContain('@example/first@1')
    expect(root?.textContent).toContain('z-last@1')
    expect(root?.textContent).not.toContain('desktop@1')
  })

  it('shows an error instead of waiting forever when notices cannot be read', async () => {
    readNotices.mockRejectedValue(new Error('unavailable'))
    await render()
    expect(root?.textContent).toContain('License notices could not be loaded.')
  })

  it('shows an error for an invalid notice file', async () => {
    readNotices.mockResolvedValue('not json')
    await render()
    expect(root?.textContent).toContain('License notices could not be loaded.')
  })

  it('rejects malformed notice entries', async () => {
    readNotices.mockResolvedValue('{"package@1":null}')
    await render()
    expect(root?.textContent).toContain('License notices could not be loaded.')
  })

  it('handles a notice file without the Desktop entry', async () => {
    readNotices.mockResolvedValue('{"example@1":{"license":"MIT"}}')
    await render()
    expect(root?.textContent).toContain('example@1')
  })
})
