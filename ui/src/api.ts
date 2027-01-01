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
  closed?: boolean // Nexus passes on what it downloads
}
export interface Machine {
  id: string
  name: string
  address: string
  online: boolean
  needs_update: boolean
  busy: number
  closed: boolean // set to a network without internet
  status: Status | null
}
export interface Overview { machines: number; online: number; tokens_per_s: number; watts: number; requests_today: number }
export interface Key { id: string; name: string; owner: string; hint: string; created: number; last_used: number | null; requests: number }
export interface User { name: string; role: 'admin' | 'user'; created: number }
export interface InstalledModel {
  id: string
  name: string
  repo: string
  kind: string
  format: 'native' | 'loom'
  size: number
  engine: string | null
  in_use: boolean
  cant_run?: string | null
  update: { download: number } | null // a newer version
  updating: boolean
  previous: number | null // bytes of the version before an update, which it can go back to
  refusals_removed: boolean
  accepted: { by: string } | null
}
export interface CatalogModel {
  id: string
  name: string
  repo: string
  engine: string
  download: number
  state: 'available' | 'downloading' | 'installed' | 'in_use'
  refusals_removed: boolean
  terms: string | null // its maker's terms aren't accepted yet
}
export interface Models {
  recommended: CatalogModel[]
  installed: InstalledModel[]
  disk: { free: number }
}
export interface Job { id: string; kind: string; title: string; state: 'running' | 'paused' | 'done' | 'failed' | 'cancelled'; done: number; total: number; message: string; copy?: boolean }
export interface Update {
  id: string // "halos" or an engine's id
  name: string
  version: string
  available: string | null
  downloaded: string | null // waits for a restart
  previous: string | null
  patch: boolean
  notes_url: string
  restart_at: number | null
  busy: boolean
  message: string
  uninstalled?: boolean
}
export interface Updates { live: boolean; checked: number | null; items: Update[] }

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
export interface Engine {
  id: string
  name: string
  description: string
  version: string
  experimental: boolean
  state: string
  message: string
  model_name: string
  go_back: { model: string } | null
  installed: boolean
  installing: boolean
  install_error: string
  disk: number // bytes it takes on the system drive, at most
}
export interface Alert { id: string; level: 'info' | 'warning' | 'error'; title: string; text: string }
export interface Engines { engines: Engine[]; alerts: Alert[] }
export interface Config { model: string | null; values: Record<string, string>; extra: Record<string, string>; mode: string; npu_models: string[] }
export interface Setting {
  key: string
  group: string
  label: string
  help: string
  kind: 'choice' | 'toggle' | 'number' | 'text' // toggle values are "1" and "0"
  default: string // "" = the engine decides
  choices: { value: string; label: string }[]
  min?: number
  max?: number
  advanced: boolean
  only: 'loom' | 'native' | null // only for a model of that format
}
export interface Estimate { text: string; verdict: 'fits' | 'tight' | 'too_big'; fix: Record<string, string> | null }
export interface EngineDetail {
  name: string
  config: Config
  recommended: Config | null
  settings: Setting[]
  modes: { id: string; name: string; text: string; npu: boolean }[]
  npu_models: { id: string; name: string; installed: boolean }[]
}
export interface Logs { sources: { id: string; name: string }[]; size: string | null; text: string }
export interface SelfTest {
  step: string | null
  report: { at: number; finished: boolean; checks: { title: string; result: 'works' | 'problem' | 'skipped'; text: string; log?: string[] }[] } | null
  can_sleep: boolean
  swap_for_sound: string | null
  other_engines: string[]
  pictures: boolean
}
