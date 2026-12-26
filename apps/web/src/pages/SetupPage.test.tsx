import { describe, it, expect, beforeEach, vi } from 'vitest'
import userEvent from '@testing-library/user-event'
import { renderWithI18n } from '../test/renderWithI18n'
import SetupPage from './SetupPage'
import { apiClient } from '../store/auth'

beforeEach(() => {
  vi.spyOn(apiClient.setup, 'status').mockResolvedValue({ needs_setup: true } as any)
  vi.spyOn(console, 'error').mockImplementation(() => {})
})

describe('SetupPage — DE', () => {
  it('rendert Header und Token-Feld', async () => {
    const { findByRole, findByLabelText } = renderWithI18n(<SetupPage />, { lang: 'de' })
    expect(await findByRole('heading', { level: 1, name: 'Erstes Setup' })).toBeInTheDocument()
    expect(await findByLabelText('Setup-Token')).toBeInTheDocument()
  })
})

describe('SetupPage — EN', () => {
  it('renders header and token field', async () => {
    const { findByRole, findByLabelText } = renderWithI18n(<SetupPage />, { lang: 'en' })
    expect(await findByRole('heading', { level: 1, name: 'Initial setup' })).toBeInTheDocument()
    expect(await findByLabelText('Setup token')).toBeInTheDocument()
  })
})

describe('SetupPage — password length', () => {
  async function submit(password: string) {
    const complete = vi.spyOn(apiClient.setup, 'complete').mockResolvedValue({} as never)
    const user = userEvent.setup()
    const view = renderWithI18n(<SetupPage />, { lang: 'de' })
    await user.type(await view.findByLabelText('Setup-Token'), 'token')
    await user.type(view.getByLabelText('Benutzername'), 'admin')
    await user.type(view.getByLabelText('E-Mail'), 'admin@example.org')
    await user.type(view.getByLabelText('Passwort'), password)
    await user.click(view.getByRole('button', { name: 'Admin anlegen' }))
    return { complete, ...view }
  }

  it('rejects a password the server would reject', async () => {
    const { complete, findByText } = await submit('x'.repeat(11))
    expect(await findByText('Mindestens 12 Zeichen')).toBeInTheDocument()
    expect(complete).not.toHaveBeenCalled()
  })

  it('accepts twelve characters', async () => {
    const { complete } = await submit('x'.repeat(12))
    await vi.waitFor(() => expect(complete).toHaveBeenCalled())
  })
})
