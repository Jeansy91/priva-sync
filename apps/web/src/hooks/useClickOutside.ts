import { useEffect } from 'react'

export function useClickOutside(
  ref:     React.RefObject<HTMLElement | null>,
  open:    boolean,
  onClose: () => void,
) {
  useEffect(() => {
    const handler = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) onClose()
    }
    if (open) document.addEventListener('mousedown', handler)
    return () => document.removeEventListener('mousedown', handler)
  }, [open])
}
