import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import { createPortal } from 'react-dom'
import { Check, ChevronDown } from 'lucide-react'
import { cn } from '@privasync/ui'

export interface InlineOption {
  value:        string
  label:        string
  icon?:        ReactNode
  destructive?: boolean
  // Draw a divider above this entry (separates actions from the choices).
  separatorBefore?: boolean
  // Action entries never show the selected check mark.
  action?:      boolean
}

interface InlineSelectProps {
  value:       string
  options:     InlineOption[]
  onChange:    (value: string) => void
  // Overrides the trigger text (e.g. a concrete date); defaults to the
  // selected option's label.
  label?:      string
  ariaLabel?:  string
  disabled?:   boolean
  align?:      'start' | 'end'
  className?:  string
}

// Compact borderless text dropdown ("Kann ansehen v"). The menu is portalled
// to <body> so scrolling dialogs cannot clip it.
export function InlineSelect({
  value, options, onChange, label, ariaLabel, disabled, align = 'end', className,
}: InlineSelectProps) {
  const [open, setOpen] = useState(false)
  const triggerRef = useRef<HTMLButtonElement>(null)
  const menuRef = useRef<HTMLDivElement>(null)
  const [pos, setPos] = useState<{ top: number; left: number } | null>(null)

  useLayoutEffect(() => {
    if (!open || !triggerRef.current) return
    const compute = () => {
      const t = triggerRef.current!.getBoundingClientRect()
      const w = menuRef.current?.offsetWidth ?? 192
      const h = menuRef.current?.offsetHeight ?? 160
      const top = window.innerHeight - t.bottom >= h + 8 || t.top < h + 8 ? t.bottom + 4 : t.top - h - 4
      const left = Math.max(8, Math.min(align === 'end' ? t.right - w : t.left, window.innerWidth - w - 8))
      setPos({ top, left })
    }
    compute()
    window.addEventListener('resize', compute)
    window.addEventListener('scroll', compute, true)
    return () => {
      window.removeEventListener('resize', compute)
      window.removeEventListener('scroll', compute, true)
    }
  }, [open, align])

  useEffect(() => {
    if (!open) return
    const onDoc = (e: MouseEvent) => {
      const n = e.target as Node
      if (triggerRef.current?.contains(n) || menuRef.current?.contains(n)) return
      setOpen(false)
    }
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') { e.stopPropagation(); setOpen(false) }
    }
    document.addEventListener('mousedown', onDoc)
    document.addEventListener('keydown', onKey, true)
    return () => {
      document.removeEventListener('mousedown', onDoc)
      document.removeEventListener('keydown', onKey, true)
    }
  }, [open])

  const selected = options.find((o) => o.value === value)
  const text = label ?? selected?.label ?? ''

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        disabled={disabled}
        aria-label={ariaLabel ? `${ariaLabel}: ${text}` : undefined}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen((o) => !o)}
        className={cn(
          'inline-flex items-center gap-1 rounded-md px-1.5 py-1 text-[13px] font-medium text-foreground whitespace-nowrap',
          'hover:bg-accent transition-colors disabled:opacity-50 disabled:cursor-not-allowed',
          className,
        )}
      >
        {text}
        <ChevronDown className={cn('h-3.5 w-3.5 opacity-60 transition-transform', open && 'rotate-180')} />
      </button>
      {open && pos && createPortal(
        <div
          ref={menuRef}
          role="menu"
          style={{ position: 'fixed', top: pos.top, left: pos.left }}
          className="z-100 min-w-44 rounded-lg border border-border bg-popover py-1 shadow-lg"
        >
          {options.map((o) => (
            <div key={o.value}>
              {o.separatorBefore && <div className="my-1 h-px bg-border" />}
              <button
                type="button"
                role="menuitem"
                onClick={() => { setOpen(false); onChange(o.value) }}
                className={cn(
                  'flex w-full items-center gap-2 px-3 py-1.5 text-left text-[13px] transition-colors',
                  o.destructive ? 'text-destructive hover:bg-destructive/10' : 'text-popover-foreground hover:bg-accent',
                )}
              >
                {o.icon ?? (
                  <Check className={cn('h-3.5 w-3.5 shrink-0 text-primary', (o.action || o.value !== value) && 'opacity-0')} />
                )}
                {o.label}
              </button>
            </div>
          ))}
        </div>,
        document.body,
      )}
    </>
  )
}
