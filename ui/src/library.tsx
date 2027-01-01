// The models Nexus keeps itself: downloaded once, copied to machines from here.
import { useEffect, useRef, useState } from 'preact/hooks'
import { api } from './api'
import { gb } from './manage'
import { ask, Btn, Loading, useGet } from './ui'

interface Going { done: number; total: number; error: string | null }
interface On { id: string; name: string; here: boolean; copy: Going | null }
interface Model { engine: string; engine_name: string; id: string; name: string; bytes: number; whole: boolean; download: Going | null; machines: On[] }
interface Offered { engine: string; engine_name: string; id: string; name: string; gib: number }
interface Library { models: Model[]; offered: Offered[]; old: string[]; used: number; free: number }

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

function Download({ offered, close, take }: { offered: Offered[]; close: () => void; take: (m: Offered) => Promise<unknown> }) {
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
            <Btn label={'Download ' + m.name} run={async () => { await take(m); close() }}>Download</Btn>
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
  if (!data) return <Loading error={error} />
  const post = async (path: string, body: unknown) => { await api('POST', path, body); await reload() }
  const drop = async (path: string) => { await api('DELETE', path); await reload() }
  const add = (m: { engine: string; id: string }) => post('/library', { engine: m.engine, id: m.id })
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
        </div>
      </section>
      {adding && <Download offered={data.offered} close={() => setAdding(false)} take={add} />}
    </>
  )
}
