// What the server answers. See src/*.rs.
export interface Session {
  setup: boolean // no admin yet
  user: { name: string; role: 'admin' | 'user' } | null
  version: string
}
export interface Status {
  version: string
  engine: string | null
  model_name: string
  state: string
  watts: number | null
  shared: boolean
  memory_used: number | null // bytes
  memory_total: number | null // GiB
  gpu_busy: number | null
  temp_c: number | null
  tokens_per_s: number | null
}
export interface Machine {
  id: string
  name: string
  address: string
  online: boolean
  needs_update: boolean
  busy: number
  status: Status | null
}
export interface Overview { machines: number; online: number; tokens_per_s: number; watts: number; requests_today: number }
export interface Key { id: string; name: string; owner: string; hint: string; created: number; last_used: number | null; requests: number }
export interface User { name: string; role: 'admin' | 'user'; created: number }
export interface Models {
  installed: { id: string; name: string; kind: string; size: number; engine: string | null; in_use: boolean }[]
}

let signedOut = () => {}
export const onSignedOut = (f: () => void) => { signedOut = f }

export async function api<T = unknown>(method: string, path: string, body?: unknown): Promise<T> {
  const r = await fetch('/api' + path, {
    method,
    headers: { 'X-Halos-Nexus': '1', ...(body === undefined ? {} : { 'Content-Type': 'application/json' }) },
    body: body === undefined ? undefined : JSON.stringify(body),
  }).catch(() => { throw new Error('halOS Nexus doesn’t answer.') })
  const data = await r.json().catch(() => ({}))
  if (!r.ok) {
    if (r.status === 401) signedOut()
    throw new Error((data as { error?: string }).error ?? 'That didn’t work.')
  }
  return data as T
}
