// The models Nexus keeps itself: downloaded once, copied to machines from here.
import { useEffect, useRef, useState } from 'preact/hooks'
import { api } from './api'
import { gb } from './manage'
import { ask, Btn, Field, Form, Loading, useGet } from './ui'

interface Going { done: number; total: number; error: string | null }
interface On { id: string; name: string; here: boolean; copy: Going | null }
interface Model { engine: string; engine_name: string; id: string; name: string; bytes: number; whole: boolean; download: Going | null; machines: On[] }
interface Share { id: string; kind: 'smb' | 'nfs'; name: string; user: string; looked: boolean; error: string | null }
interface Offered { engine: string; engine_name: string; id: string; name: string; gib: number; shares: { id: string; name: string }[] }
interface Library { models: Model[]; offered: Offered[]; old: string[]; shares: Share[]; used: number; free: number; kept_for_machines: number }

// Names come from machines, and go into an address.
const at = (m: { engine: string; id: string }, more = '') => `/library/${encodeURIComponent(m.engine)}/${encodeURIComponent(m.id)}${more}`

const and = (names: string[]) => names.length < 2 ? names.join('') : names.slice(0, -1).join(', ') + ' and ' + names[names.length - 1]

function Progress({ going, label }: { going: Going; label: string }) {
  const part = going.total ? Math.min(100, (going.done / going.total) * 100) : 0
  return (
    <>
      <span class="mut sm">{label}: {gb(going.done)}</span>
      <span class="bar" role="progressbar" aria-label={label} aria-valuenow={Math.round(part)} aria-valuemin={0} aria-valuemax={100}><i style={{ width: part + '%' }} /></span>
    </>
  )
}

function AddShare({ close, done }: { close: () => void; done: () => unknown }) {
  const box = useRef<HTMLDialogElement>(null)
  const [kind, setKind] = useState<'smb' | 'nfs'>('smb')
  const [server, setServer] = useState('')
  const [folder, setFolder] = useState('')
  const [user, setUser] = useState('')
  const [password, setPassword] = useState('')
  useEffect(() => { box.current?.showModal() }, [])
  return (
    <dialog ref={box} onCancel={close}>
      <h2>Add a share</h2>
      <p class="mut sm">Nexus only reads it. Machines never sign in to it.</p>
      <Form ok="Connect" run={async () => { await api('POST', '/shares', { kind, server, folder, user, password }); await done(); close() }}>
        <label>Kind<select value={kind} onChange={(e) => setKind(e.currentTarget.value as 'smb' | 'nfs')}><option value="smb">SMB (Windows, most NAS)</option><option value="nfs">NFS (Linux, some NAS)</option></select></label>
        <Field label="Server" value={server} set={setServer} placeholder="nas.local" />
        {kind === 'smb' ? (
          <>
            <Field label="Share, and a folder in it if you like" value={folder} set={setFolder} placeholder="models" />
            <label>Name to sign in with (empty for a guest)<input value={user} autocomplete="off" autocapitalize="off" onInput={(e) => setUser(e.currentTarget.value)} /></label>
            <label>Password<input type="password" value={password} autocomplete="off" onInput={(e) => setPassword(e.currentTarget.value)} /></label>
          </>
        ) : (
          <>
            <Field label="Folder, as the server shares it" value={folder} set={setFolder} placeholder="/volume1/models" />
            <p class="mut sm">NFS has no password: on the server, let this computer read that folder.</p>
          </>
        )}
      </Form>
      <div class="acts"><button type="button" class="b" onClick={close}>Cancel</button></div>
    </dialog>
  )
}

function Download({ offered, close, take }: { offered: Offered[]; close: () => void; take: (m: Offered, share?: string) => Promise<unknown> }) {
  const box = useRef<HTMLDialogElement>(null)
  const [find, setFind] = useState('')
  useEffect(() => { box.current?.showModal() }, [])
  const words = find.toLowerCase().split(/\s+/).filter(Boolean)
  const found = offered.filter((m) => words.every((w) => `${m.name} ${m.engine_name}`.toLowerCase().includes(w)))
  return (
    <dialog ref={box} onCancel={close}>
      <h2>Download a model</h2>
      <label>Find a model<input type="search" value={find} onInput={(e) => setFind(e.currentTarget.value)} /></label>
      <div class="rows list">
        {found.map((m) => (
          <div key={m.engine + '/' + m.id}>
            <span class="fill"><b class="break">{m.name}</b><span class="mut sm">about {m.gib} GB · {m.engine_name}</span></span>
            <span class="acts start">
              {m.shares.map((s) => <Btn key={s.id} label={`Take ${m.name} from ${s.name}`} run={async () => { await take(m, s.id); close() }}>From {s.name}</Btn>)}
              <Btn label={'Download ' + m.name} run={async () => { await take(m); close() }}>Download</Btn>
            </span>
          </div>
        ))}
        {!found.length && <p class="mut">{offered.length ? 'No model has that name.' : 'There is nothing more to download.'}</p>}
      </div>
      <div class="acts"><button type="button" class="b" onClick={close}>Close</button></div>
    </dialog>
  )
}

export function LibraryPage() {
  const { data, error, reload } = useGet<Library>('/library', 3000)
  const [adding, setAdding] = useState(false)
  const [sharing, setSharing] = useState(false)
  if (!data) return <Loading error={error} />
  const post = async (path: string, body: unknown) => { await api('POST', path, body); await reload() }
  const drop = async (path: string) => { await api('DELETE', path); await reload() }
  const add = (m: { engine: string; id: string }, share?: string) => post('/library', { engine: m.engine, id: m.id, share })
  const remove = async (m: Model) => {
    if (await ask(`Delete ${m.name} from the library? Machines keep their own copies.`, 'Delete')) await drop(at(m))
  }
  return (
    <>
      <div class="head"><h1>Library</h1><button type="button" class="b p" onClick={() => setAdding(true)}>Download a model</button></div>
      <p class="mut">Download a model once. Your machines copy it from here, without using the internet.</p>
      {!!data.old.length && <p class="note wa">Update halOS on {and(data.old)} to copy models to it from here.</p>}
      <section>
        <h2>Models</h2>
        {!data.models.length && <p class="mut">Nothing is here yet.</p>}
        {!!data.models.length && <div class="rows">
          {data.models.map((m) => {
            const has = m.machines.filter((x) => x.here)
            const could = m.machines.filter((x) => !x.here && (!x.copy || x.copy.error))
            const copies = m.machines.filter((x) => x.copy && !x.here)
            return (
              <div key={m.engine + '/' + m.id}>
                <span class="fill">
                  <b class="break">{m.name}</b>
                  <span class="mut sm">{m.whole ? gb(m.bytes) + ' · ' : ''}{m.engine_name}{has.length ? ' · on ' + and(has.map((x) => x.name)) : ''}</span>
                  {m.download && !m.download.error && <Progress going={m.download} label="Downloading" />}
                  {m.download?.error && <span class="err sm break">{m.download.error}</span>}
                  {!m.whole && !m.download && <span class="mut sm">The download stopped.</span>}
                </span>
                <span class="acts start">
                  {(!m.whole && (!m.download || m.download.error)) && <Btn label={'Go on downloading ' + m.name} run={() => add(m)}>Try again</Btn>}
                  {m.whole && could.map((x) => (
                    <Btn key={x.id} label={`Copy ${m.name} to ${x.name}`} run={() => post(at(m, '/copy'), { machine: x.id })}>Copy to {x.name}</Btn>
                  ))}
                  <Btn kind="d" label={'Delete ' + m.name} run={() => remove(m)}>Delete</Btn>
                </span>
                {copies.map((x) => (
                  <div class="copying" key={x.id}>
                    <span class="fill">
                      {x.copy!.error
                        ? <span class="err sm break">Not copied to {x.name}. {x.copy!.error}</span>
                        : <Progress going={x.copy!} label={'Copying to ' + x.name} />}
                    </span>
                    <Btn label={(x.copy!.error ? 'Dismiss: ' : 'Stop copying to ') + x.name} run={() => drop(at(m, '/copy/' + x.id))}>{x.copy!.error ? 'Dismiss' : 'Stop'}</Btn>
                  </div>
                ))}
              </div>
            )
          })}
        </div>}
      </section>
      <section>
        <h2>Where models are kept</h2>
        <div class="rows">
          <div><span class="fill"><b>Nexus’s own storage</b><span class="mut sm">{gb(data.used)} used · {gb(data.free)} free</span>
            <span class="bar"><i style={{ width: (data.used + data.free ? (data.used / (data.used + data.free)) * 100 : 0) + '%' }} /></span></span></div>
          {data.kept_for_machines > 0 && <div><span class="fill"><b>Kept for machines without internet</b><span class="mut sm">{gb(data.kept_for_machines)} of halOS and engines, so that the next machine gets them from here</span></span>
            <Btn kind="d" run={async () => { if (await ask('Delete what is kept for machines? It is downloaded again when one asks.', 'Delete')) { await api('DELETE', '/mirror'); await reload() } }}>Delete</Btn></div>}
          {data.shares.map((s) => (
            <div key={s.id}>
              <span class="fill">
                <b class="break">{s.name}</b>
                <span class="mut sm">{s.kind === 'nfs' ? 'NFS' : `SMB · ${s.user || 'as a guest'}`} · read only</span>
                {s.error && <span class="err sm break">Nexus can’t read it: {s.error}.</span>}
              </span>
              <span class="acts start">
                <Btn label={'Look again at ' + s.name} run={() => post(`/shares/${s.id}/look`, undefined)}>Look again</Btn>
                <Btn kind="d" label={'Remove ' + s.name} run={async () => { if (await ask(`Remove ${s.name}? Nothing on it is touched.`, 'Remove')) await drop('/shares/' + s.id) }}>Remove</Btn>
              </span>
            </div>
          ))}
        </div>
        <div><button type="button" class="b" onClick={() => setSharing(true)}>Add a share</button></div>
      </section>
      {adding && <Download offered={data.offered} close={() => setAdding(false)} take={add} />}
      {sharing && <AddShare close={() => setSharing(false)} done={reload} />}
    </>
  )
}
