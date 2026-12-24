export function formatDate(iso: string, locale: string): string {
  const d = new Date(iso)
  // Guard against empty/placeholder/unparseable input so the UI never
  // shows the literal "Invalid Date" — fall back to a neutral em-dash.
  if (Number.isNaN(d.getTime())) return '—'
  return d.toLocaleString(locale, {
    year: 'numeric', month: '2-digit', day: '2-digit',
    hour: '2-digit', minute: '2-digit',
  })
}
