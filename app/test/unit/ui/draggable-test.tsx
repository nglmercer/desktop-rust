import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import * as React from 'react'
import { dragAndDropManager } from '../../../src/lib/drag-and-drop-manager'
import { mouseScroller } from '../../../src/lib/mouse-scroller'
import { DropTargetSelector } from '../../../src/models/drag-drop'
import { Draggable } from '../../../src/ui/lib/draggable'
import { fireEvent, render, screen } from '../../helpers/ui/render'

describe('Draggable', () => {
  const originalHitTest = Object.getOwnPropertyDescriptor(
    document,
    'elementFromPoint'
  )

  beforeEach(() => vi.useFakeTimers())

  afterEach(() => {
    fireEvent.mouseUp(document)
    if (originalHitTest === undefined) {
      Reflect.deleteProperty(document, 'elementFromPoint')
    } else {
      Object.defineProperty(document, 'elementFromPoint', originalHitTest)
    }
    vi.restoreAllMocks()
    vi.unstubAllGlobals()
    vi.useRealTimers()
  })

  it.each([false, true])(
    'uses the native event target and ends on release (elementFromPoint present: %s)',
    async hasHitTest => {
      const elementFromPoint = vi.fn(() => null)
      vi.stubGlobal('__GPUIJS_NATIVE__', true)
      Object.defineProperty(document, 'elementFromPoint', {
        configurable: true,
        value: hasHitTest ? elementFromPoint : undefined,
      })
      const setupMouseScroll = vi.spyOn(mouseScroller, 'setupMouseScroll')
      const onDragEnd = vi.fn()
      const onRemoveDragElement = vi.fn()
      render(
        <>
          <Draggable
            isEnabled={true}
            onDragStart={vi.fn()}
            onRenderDragElement={vi.fn()}
            onRemoveDragElement={onRemoveDragElement}
            onDragEnd={onDragEnd}
            dropTargetSelectors={[DropTargetSelector.Commit]}
          >
            Source commit
          </Draggable>
          <div className="commit">
            <span>Target commit</span>
          </div>
        </>
      )

      const target = screen.getByText('Target commit')
      fireEvent.mouseDown(screen.getByText('Source commit'), { button: 0 })
      await vi.advanceTimersByTimeAsync(100)
      fireEvent.mouseMove(target, { clientY: 50 })
      expect(setupMouseScroll).toHaveBeenCalledWith(target, 50)
      expect(dragAndDropManager.isDragInProgress).toBe(true)

      fireEvent.mouseUp(target)
      fireEvent.mouseMove(target, { clientY: 51 })
      expect(onDragEnd).toHaveBeenCalledExactlyOnceWith(
        DropTargetSelector.Commit
      )
      expect(onRemoveDragElement).toHaveBeenCalledTimes(1)
      expect(setupMouseScroll).toHaveBeenCalledTimes(1)
      expect(elementFromPoint).not.toHaveBeenCalled()
      expect(dragAndDropManager.isDragInProgress).toBe(false)
    }
  )
})
