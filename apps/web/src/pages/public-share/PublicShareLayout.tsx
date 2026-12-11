import { useState, type ReactNode } from 'react'
import { Moon, ShieldCheck, Sun } from 'lucide-react'
import { Button, setThemePreference } from '@privasync/ui'
import { useTranslation } from '@privasync/i18n'
import PreLoginLanguagePicker from '../../components/PreLoginLanguagePicker'

function isDark(): boolean {
  return document.documentElement.classList.contains('dark')
}

/** Shared chrome (header, footer) for every state of the public share page. */
export default function PublicShareLayout({
  children,
  label,
  wide = false,
}: {
  children: ReactNode
  label?: string
  /** Full-width header and a main area that fills the viewport height. */
  wide?: boolean
}) {
  const { t } = useTranslation()
  const [dark, setDark] = useState(isDark)

  const toggleTheme = () => {
    const next = !isDark()
    setThemePreference(next ? 'dark' : 'light')
    setDark(next)
  }

  return (
    <div className="min-h-dvh flex flex-col bg-background">
      <header className="border-b border-border">
        <div className={`${wide ? 'px-4 sm:px-6 lg:px-8' : 'max-w-4xl mx-auto px-4 sm:px-6'} py-2.5 flex items-center gap-2.5`}>
          <img src="/logo.png" alt="" className="h-7 w-7" />
          <div className="leading-tight">
            <p className="font-semibold text-sm">PrivaSync</p>
            <p className="hidden sm:block text-[11px] text-muted-foreground">{label ?? t('shares.publicLabel')}</p>
          </div>
          <div className="ml-auto flex items-center gap-1">
            <div className="hidden sm:block"><PreLoginLanguagePicker /></div>
            <div className="sm:hidden"><PreLoginLanguagePicker compact /></div>
            <Button
              type="button"
              variant="ghost"
              size="icon"
              className="h-8 w-8"
              onClick={toggleTheme}
              aria-label={t('shares.publicThemeToggle')}
            >
              {dark ? <Sun className="h-4 w-4" /> : <Moon className="h-4 w-4" />}
            </Button>
          </div>
        </div>
      </header>

      <main className={wide ? 'flex flex-1 flex-col' : 'flex-1'}>{children}</main>

      <footer className="border-t border-border">
        <p className="flex items-center justify-center gap-1.5 px-4 py-4 text-center text-xs text-muted-foreground">
          <ShieldCheck className="h-3.5 w-3.5 shrink-0" />
          {t('shares.publicProvidedBy')}
        </p>
      </footer>
    </div>
  )
}
