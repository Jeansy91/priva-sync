import { Folder, Smartphone } from 'lucide-react'

// Icon of a folder; the sync root of a mobile device shows a phone instead.
export function FolderIcon({ device, className }: { device?: boolean; className?: string }) {
  const Icon = device ? Smartphone : Folder
  return <Icon className={className} />
}
