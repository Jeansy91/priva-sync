import { describe, it, expect, vi } from 'vitest'
import { renderHook } from '@testing-library/react'
import { useClickOutside } from './useClickOutside'

describe('useClickOutside', () => {
  it('closes on a mousedown outside only while open', () => {
    const inside = document.createElement('div')
    document.body.appendChild(inside)
    const onClose = vi.fn()
    const ref = { current: inside }
    const press = (target: Node) => target.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }))
    const { rerender, unmount } = renderHook(({ open }) => useClickOutside(ref, open, onClose), {
      initialProps: { open: false },
    })
    press(document.body)
    expect(onClose).not.toHaveBeenCalled()
    rerender({ open: true })
    press(inside)
    expect(onClose).not.toHaveBeenCalled()
    press(document.body)
    expect(onClose).toHaveBeenCalledOnce()
    unmount()
    press(document.body)
    expect(onClose).toHaveBeenCalledOnce()
    inside.remove()
  })
})
