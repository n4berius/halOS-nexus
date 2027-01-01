// A machine's models and updates: what its own Models and Updates pages do, asked over the link.
import type { ComponentChildren } from 'preact'
import { useEffect, useRef, useState } from 'preact/hooks'
import { api, type CatalogModel, type InstalledModel, type Job, type Machine, type Models, type Update, type Updates } from './api'
import { ask, Btn, Loading, tell, useGet } from './ui'

/**
 * The address of a request to one machine. Engine, model and job names in it come from that machine,
 * and one with "../" in it would send the request to another machine, so only plain names pass.
 */
export function on(m: Machine, path: string) {
  const [way] = path.split('?')
  if (!way.split('/').every((p) => /^[A-Za-z0-9._-]+$/.test(p) && p !== '.' && p !== '..')) throw new Error('That machine sent a name Nexus can’t use.')
  return `/machines/${m.id}/do/${path}`
}
export const gb = (bytes: number) => bytes < 1e8 ? Math.ceil(bytes / 1e6) + ' MB' : (bytes / 1e9).toFixed(1) + ' GB'

function Modal(p: { title: string; close: () => void; children: ComponentChildren }) {
  const box = useRef<HTMLDialogElement>(null)
  useEffect(() => { box.current?.showModal() }, [])
  return (
    <dialog ref={box} onCancel={p.close}>
      <h2>{p.title}</h2>
      {p.children}
    </dialog>
  )
}

/** Something to read and accept before `run`: the terms of a model's maker, or the warning. */
interface Gate { title: string; warning?: boolean; text?: string; url?: string; agree: string; ok: string; run: () => Promise<unknown> }

function Accept({ gate, close }: { gate: Gate; close: () => void }) {
  const [yes, setYes] = useState(false)
  return (
    <Modal title={gate.title} close={close}>
      {gate.warning && <>
        <p class="note er"><b>⚠ WARNING: This model has had its refusals removed</b></p>
        <p>Its maker changed it so that it no longer turns requests down. It can write harmful, illegal, offensive or false things, and halOS doesn’t filter them. Everyone with a key can use it while it runs.</p>
      </>}
      {gate.text && <pre class="terms">{gate.text}</pre>}
      {gate.url?.startsWith('https://') && <p><a href={gate.url} target="_blank" rel="noreferrer">Read them at their source</a></p>}
      <label class="pick"><input type="checkbox" checked={yes} onChange={(e) => setYes(e.currentTarget.checked)} /><span>{gate.agree}</span></label>
      <div class="acts">
        <button type="button" class="b" onClick={close}>Cancel</button>
        <button type="button" class="b p" disabled={!yes} onClick={() => { close(); gate.run().catch((e: Error) => tell(e.message)) }}>{gate.ok}</button>
      </div>
    </Modal>
  )
}

const RESPONSIBLE = 'I understand this and accept responsibility for how this model is used.'

export function ModelsTab({ m }: { m: Machine }) {
  const { data, error, reload } = useGet<Models>(on(m, 'models'), 5000)
  const { data: jobs, reload: again } = useGet<Job[]>(on(m, 'jobs'), 3000)
  const [gate, setGate] = useState<Gate | null>(null)
  const [find, setFind] = useState('')
  const [all, setAll] = useState(false)
  const post = async (path: string, body?: unknown) => { await api('POST', on(m, path), body); await Promise.all([reload(), again()]) }
  const engine = m.status?.engine
  const stopped = m.status?.state === 'stopped' || m.status?.state === 'failed'
  if (!data) return <Loading error={error} />

  /** Runs `run`, after the warning and its acceptance on the machine if the model asks for them. */
  const warned = (x: { name: string; repo: string; refusals_removed: boolean }, done: boolean, ok: string, run: () => Promise<unknown>) => {
    if (!x.refusals_removed || done) return run()
    setGate({ title: x.name, warning: true, agree: RESPONSIBLE, ok, run: async () => { await post('models/accept', { repo: x.repo }); await run() } })
    return Promise.resolve()
  }
  const download = async (x: CatalogModel) => {
    const run = () => warned(x, false, 'Accept and download', () => post('models/download', { catalog: x.id }))
    if (!x.terms) return run()
    const t = await api<{ text: string; url: string }>('GET', on(m, 'models/terms?repo=' + encodeURIComponent(x.repo)))
    setGate({ title: 'Terms of ' + x.name, text: t.text, url: t.url, agree: 'I accept these terms.', ok: 'Accept and download', run: async () => { await post('models/accept', { repo: 'terms:' + x.repo }); await run() } })
  }
  const use = (x: InstalledModel) => warned(x, !!x.accepted, 'Accept and use', () => post(`engines/${x.engine}/use`, { model: x.id }))
  const remove = async (x: InstalledModel) => {
    if (!(await ask(`Delete ${x.name} on ${m.name}? This frees ${gb(x.size)}.`, 'Delete'))) return
    await api('DELETE', on(m, 'models/' + encodeURIComponent(x.id)))
    await reload()
  }

  const installed = data.installed.filter((x) => x.kind === 'main')
  const going = (jobs ?? []).filter((j) => j.kind === 'model' && !j.copy && (j.state === 'running' || j.state === 'paused' || j.state === 'failed'))
  const words = find.toLowerCase().split(/\s+/).filter(Boolean)
  const offered = data.recommended.filter((x) => x.state === 'available' && words.every((w) => `${x.name} ${x.engine}`.toLowerCase().includes(w)))
  // A long list of them is of no use on a phone: the first few, and a search.
  const shown = all || words.length ? offered : offered.slice(0, 8)
  return (
    <>
      <section>
        <h2>On this machine</h2>
        {!installed.length && <p class="mut">None yet. Download one below.</p>}
        <div class="rows">
          {installed.map((x) => (
            <div key={x.id}>
              <span class="fill break"><b>{x.name}</b>
                <span class="mut sm">{gb(x.size)}{x.engine && ' · ' + x.engine}{x.refusals_removed && ' · refusals removed'}{x.cant_run && ' · ' + x.cant_run}</span>
              </span>
              {x.in_use ? <span class="chip ok">In use</span> : x.engine && !x.cant_run && <Btn label={'Use ' + x.name} run={async () => use(x)}>Use</Btn>}
              {x.update && !x.updating && <Btn label={'Update ' + x.name} run={() => post(`models/${encodeURIComponent(x.id)}/update`, {})}>Update</Btn>}
              {x.previous != null && !x.updating && <Btn label={'Go back to the earlier ' + x.name} run={async () => { if (await ask(`Go back to the earlier version of ${x.name}? The engine restarts.`, 'Go back')) await post(`models/${encodeURIComponent(x.id)}/back`) }}>Go back</Btn>}
              {!x.in_use && <Btn kind="d" label={'Delete ' + x.name} run={() => remove(x)}>Delete</Btn>}
            </div>
          ))}
        </div>
        <div class="acts start">
          {engine && (stopped
            ? <Btn run={() => post(`engines/${engine}/start`)}>Start the engine</Btn>
            : <Btn run={async () => { if (await ask(`Stop the engine on ${m.name}? Requests to it will fail.`, 'Stop')) await post(`engines/${engine}/stop`) }}>Stop the engine</Btn>)}
          <Btn busy="Checking" run={() => post('models/check')}>Check for newer versions</Btn>
        </div>
      </section>
      {!!going.length && <section>
        <h2>Downloading</h2>
        <div class="rows">
          {going.map((j) => (
            <div key={j.id}>
              <span class="fill break"><b>{j.title}</b>
                <span class={j.state === 'failed' ? 'err sm' : 'mut sm'}>{j.state === 'failed' ? j.message : j.total ? `${gb(j.done)} of ${gb(j.total)}${j.state === 'paused' ? ' · paused' : ''}` : j.message}</span>
                {!!j.total && j.state !== 'failed' && <span class="bar" aria-hidden="true"><i style={{ width: (100 * j.done) / j.total + '%' }} /></span>}
              </span>
              {j.state === 'running' && <Btn label={'Pause ' + j.title} run={() => post(`jobs/${j.id}/pause`)}>Pause</Btn>}
              {j.state !== 'running' && <Btn label={'Resume ' + j.title} run={() => post(`jobs/${j.id}/resume`)}>Resume</Btn>}
              <Btn label={'Cancel ' + j.title} run={() => post(`jobs/${j.id}/cancel`)}>Cancel</Btn>
            </div>
          ))}
        </div>
      </section>}
      <section>
        <h2>Download</h2>
        <p class="mut sm">{gb(data.disk.free)} free on its drive.</p>
        <label>Find a model<input type="search" value={find} onInput={(e) => setFind(e.currentTarget.value)} /></label>
        <div class="rows">
          {shown.map((x) => (
            <div key={x.id}>
              <span class="fill break"><b>{x.name}</b><span class="mut sm">{[x.download > 0 && gb(x.download), x.engine, x.refusals_removed && 'refusals removed'].filter(Boolean).join(' · ')}</span></span>
              <Btn label={'Download ' + x.name} run={() => download(x)}>Download</Btn>
            </div>
          ))}
        </div>
        {shown.length < offered.length && <div class="acts start"><button type="button" class="b" onClick={() => setAll(true)}>Show all {offered.length}</button></div>}
        {!!words.length && !offered.length && <p class="mut">No model by that name is offered here.</p>}
      </section>
      {gate && <Accept gate={gate} close={() => setGate(null)} />}
    </>
  )
}

export const day = (t: number) => new Date(t * 1000).toLocaleString([], { weekday: 'short', day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' })
// What a datetime-local field takes: this browser's time, without a zone.
const local = (t: Date) => new Date(t.getTime() - t.getTimezoneOffset() * 60000).toISOString().slice(0, 16)
const tonight = () => { const t = new Date(); t.setDate(t.getDate() + 1); t.setHours(3, 0, 0, 0); return local(t) }

function Install({ m, u, close, done }: { m: Machine; u: Update; close: () => void; done: () => unknown }) {
  const [later, setLater] = useState(false)
  const [at, setAt] = useState(tonight)
  const system = u.id === 'halos'
  const run = async () => {
    await api('POST', on(m, `updates/${u.id}/install`), later ? { at: Math.floor(new Date(at).getTime() / 1000) } : {})
    close()
    await done()
  }
  return (
    <Modal title={`Update ${u.name} to ${u.available ?? u.downloaded}`} close={close}>
      <p class="mut">{system ? `${m.name} restarts to finish. The version it has now stays on its drive.` : `${u.name} restarts to finish, so replies being written then stop. Models and settings stay.`}</p>
      <label class="pick"><input type="radio" name="when" checked={!later} onChange={() => setLater(false)} /><span>Restart as soon as it is downloaded</span></label>
      <label class="pick"><input type="radio" name="when" checked={later} onChange={() => setLater(true)} /><span>Restart at a time I choose</span></label>
      {later && <label>Restart at<input type="datetime-local" min={local(new Date())} value={at} onInput={(e) => setAt(e.currentTarget.value)} /></label>}
      <div class="acts">
        <button type="button" class="b" onClick={close}>Cancel</button>
        <Btn kind="p" run={run}>{later ? 'Download and restart later' : 'Download and restart'}</Btn>
      </div>
    </Modal>
  )
}

export function UpdatesTab({ m }: { m: Machine }) {
  const { data, error, reload } = useGet<Updates>(on(m, 'updates'), 3000)
  const [open, setOpen] = useState<Update | null>(null)
  const post = async (path: string, body?: unknown) => { await api('POST', on(m, path), body); await reload() }
  const power = async (action: 'restart' | 'shutdown') => {
    const word = action === 'restart' ? 'Restart' : 'Shut down'
    const text = action === 'restart' ? `Restart ${m.name}? Its models stop for a few minutes.` : `Shut down ${m.name}? Someone has to press its power button to start it again.`
    if (await ask(text, word)) await api('POST', on(m, 'system/power'), { action })
  }
  if (!data) return <Loading error={error} />
  const halos = data.items.filter((u) => u.id === 'halos' && !data.live)
  const engines = data.items.filter((u) => u.id !== 'halos' && !u.uninstalled)
  const row = (u: Update) => {
    const next = u.available ?? u.downloaded
    return (
      <div key={u.id}>
        <span class="fill break">
          <b>{u.name} {u.version}</b>
          <span class="mut sm">{next ? (u.patch ? 'Security patch ' : 'Version ') + next + (u.available ? ' is out' : ' is ready') : data.checked ? 'Up to date' : 'Not checked yet'}</span>
          {u.restart_at && <span class="sm">Restarts into it {day(u.restart_at)}.</span>}
          {u.busy ? <span class="mut sm">{u.message}…</span> : u.message && <span class="err sm">{u.message}</span>}
        </span>
        {next && u.notes_url.startsWith('https://') && <a href={u.notes_url} target="_blank" rel="noreferrer">What’s new</a>}
        {u.restart_at && <Btn run={() => post(`updates/${u.id}/cancel`)}>Cancel restart</Btn>}
        {u.id !== 'halos' && u.previous && !u.busy && <Btn label={`Go back to ${u.name} ${u.previous}`} run={async () => { if (await ask(`Go back to ${u.name} ${u.previous}? It restarts.`, 'Go back')) await post(`updates/${u.id}/back`) }}>Go back to {u.previous}</Btn>}
        {next && !u.busy && <button type="button" class="b p" aria-label={'Update ' + u.name} onClick={() => setOpen(u)}>{u.restart_at ? 'Change' : 'Update'}</button>}
      </div>
    )
  }
  return (
    <>
      <section>
        <div class="acts start"><span class="fill mut sm">{data.checked ? 'Last checked ' + day(data.checked) + '.' : 'Not checked since it last started.'} Nothing installs by itself, except security patches if the machine is set to.</span>
          <Btn busy="Checking" run={() => post('updates/check')}>Check now</Btn></div>
      </section>
      <section>
        <h2>halOS</h2>
        {data.live ? <p class="mut">It was started from the network, so halOS has no updates.</p> : <>
          <div class="rows">{halos.map(row)}</div>
          <p class="mut sm">To go back to an earlier halOS, use the machine’s own page: that also brings back its old password.</p>
        </>}
      </section>
      <section>
        <h2>Engines</h2>
        <div class="rows">{engines.map(row)}</div>
      </section>
      <section>
        <h2>Power</h2>
        <div class="acts start"><Btn run={() => power('restart')}>Restart</Btn><Btn kind="d" run={() => power('shutdown')}>Shut down</Btn></div>
      </section>
      {open && <Install m={m} u={open} close={() => setOpen(null)} done={reload} />}
    </>
  )
}
