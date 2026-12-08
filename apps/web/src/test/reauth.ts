import { screen, within } from '@testing-library/react'
import type { UserEvent } from '@testing-library/user-event'

/** Fills in and confirms the password re-auth dialog (German UI). */
export async function confirmReauth(u: UserEvent, password = 'secret-pw') {
  const dialog = await screen.findByRole('dialog')
  await u.type(within(dialog).getByLabelText('Aktuelles Passwort'), password)
  await u.click(within(dialog).getByRole('button', { name: 'Bestätigen' }))
}
