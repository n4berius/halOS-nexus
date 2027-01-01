// The overview, one machine, and adding one.
import { useState } from 'preact/hooks'
import { api, type Machine, type Overview } from './api'
import { Alerts, AlertCount, EngineSettings, EnginesTab, LogsTab, SelfTestPart } from './engines'
import { ModelsTab, UpdatesTab } from './manage'
import { ask, Btn, Field, Form, Loading, tell, useGet } from './ui'

const STATES: Record<string, string> = { running: 'Working', asleep: 'Asleep', starting: 'Starting', installing: 'Installing', stopped: 'Stopped', failed: 'Failed', not_set_up: 'Not set up' }

function State({ m }: { m: Machine }) {
  if (!m.online) return <span class="chip er">No answer</span>
  if (m.needs_update) return <span class="chip wa">Needs an update</span>
  const state = m.status?.state ?? ''
  return <span class={'chip ' + (state === 'running' ? 'ok' : state === 'failed' ? 'er' : '')}>{STATES[state] ?? state}</span>
}

function Meter({ name, text, part, kind }: { name: string; text: string; part: number; kind?: 'g' }) {
  return (
    <div>
      <div class="meter"><span>{name}</span><span>{text}</span></div>
      <div class="bar" aria-hidden="true"><i class={kind} style={{ width: Math.max(0, Math.min(100, part)) + '%' }} /></div>
    </div>
  )
}

/** What a machine is doing. Older halOS tells less, and what it doesn't tell is left out. */
function Readings({ m }: { m: Machine }) {
  const s = m.online ? m.status : null
  if (!s) return null
  const used = s.memory_used != null ? s.memory_used / 2 ** 30 : null
  return (
    <>
      {used != null && s.memory_total ? <Meter name="Memory" text={`${Math.round(used)} of ${Math.round(s.memory_total)} GB`} part={(used / s.memory_total) * 100} /> : null}
      {s.gpu_busy != null && <Meter name="Graphics" text={Math.round(s.gpu_busy) + '%'} part={s.gpu_busy} kind="g" />}
      <div class="trio">
        <div><b>{s.tokens_per_s != null ? Math.round(s.tokens_per_s) : '–'}</b>tokens/s</div>
        <div><b>{s.watts != null ? Math.round(s.watts) + ' W' : '–'}</b>power</div>
        <div><b>{s.temp_c != null ? Math.round(s.temp_c) + ' °C' : '–'}</b>temperature</div>
      </div>
    </>
  )
}

export function OverviewPage() {
  const { data: totals } = useGet<Overview>('/overview', 3000)
  const { data: machines, error } = useGet<Machine[]>('/machines', 3000)
  if (!machines) return <Loading error={error} />
  return (
    <>
      <div class="head"><h1>Overview</h1>{machines.length > 0 && <a class="b p" href="#/add">Add a machine</a>}</div>
      {error && <p class="err" role="alert">{error}</p>}
      {!machines.length ? (
        <div class="empty">
          <h2>No machines yet</h2>
          <p class="mut">Connect a halOS machine to see it here and use its models through one address.</p>
          <a class="b p" href="#/add">Add a machine</a>
        </div>
      ) : (
        <>
          {totals && <div class="stats">
            <div><b>{totals.online} of {totals.machines}</b><span class="mut">machines answering</span></div>
            <div><b>{Math.round(totals.tokens_per_s)}</b><span class="mut">tokens/s right now</span></div>
            <div><b>{totals.requests_today.toLocaleString()}</b><span class="mut">requests today</span></div>
            <div><b>{totals.watts ? Math.round(totals.watts) + ' W' : '–'}</b><span class="mut">power now</span></div>
          </div>}
          <section>
            <h2>Machines</h2>
            <div class="cards">
              {machines.map((m) => (
                <a key={m.id} class="card" href={'#/machine/' + m.id}>
                  <div class="top"><b>{m.name}</b><span class="chips">{m.online && <AlertCount m={m} />}<State m={m} /></span></div>
                  <div class="mut break">{m.status?.model_name || 'No model yet'}</div>
                  <Readings m={m} />
                </a>
              ))}
            </div>
          </section>
        </>
      )}
    </>
  )
}

export function AddPage() {
  const [address, setAddress] = useState('')
  const [code, setCode] = useState('')
  return (
    <>
      <div class="head"><h1>Add a machine</h1></div>
      <section>
        <p>On the halOS machine, open <b>Settings</b>, <b>Other machines</b>, and choose <b>Connect to halOS Nexus</b>. It shows its address and a code.</p>
        <div class="note wa">
          <p><b>Before you connect it.</b> From then on the machine is managed here:</p>
          <ul>
            <li>Only halos_admin can still sign in on it. Other people and their paired apps are signed out.</li>
            <li>Its own API keys stop working. Programs use Nexus’s address, with a key made here. Nexus passes on chat, completions, embeddings and reranking, not pictures, speech or music yet.</li>
            <li>Its users, keys, limits, chats and memories are set aside, not deleted. They work again when you disconnect it. From your first machine, you can then copy users and keys into Nexus.</li>
          </ul>
        </div>
        <Form ok="Connect" run={async () => {
          const all = await api<Machine[]>('POST', '/machines', { address, code })
          // The first one can hand over its users and keys.
          location.hash = all.length === 1 ? '#/bring/' + all[0].id : '#/'
        }}>
          <Field label="Address of the machine" value={address} set={setAddress} placeholder="halos.local" />
          <Field label="Code it shows" value={code} set={setCode} />
        </Form>
        <p class="mut sm">Nexus can then manage its models, engines and updates, and read its logs. Either side can disconnect.</p>
      </section>
    </>
  )
}

const TABS = [['models', 'Models'], ['engines', 'Engines'], ['updates', 'Updates'], ['logs', 'Logs'], ['status', 'Status']]

export function MachinePage({ id, tab, part }: { id: string; tab: string; part: string }) {
  const { data: machines, error } = useGet<Machine[]>('/machines', 3000)
  const m = machines?.find((x) => x.id === id)
  if (!machines) return <Loading error={error} />
  if (!m) return <p>That machine isn’t connected. <a href="#/">Back to Overview</a></p>
  const s = m.status
  // One that doesn't answer has nothing to show but where it is looked for.
  const here = !m.online ? 'status' : TABS.some(([t]) => t === tab) ? tab : 'models'
  return (
    <>
      <div class="head"><h1 class="break">{m.name}</h1><State m={m} /></div>
      {!m.online && <p class="note wa">It doesn’t answer. If your router gave it a new address, type it below.</p>}
      {m.online && s && !s.shared && <p class="note wa">Its halOS is older and doesn’t know Nexus: while it is connected, even halos_admin has no chat there. Update halOS on it.</p>}
      {m.online && <Alerts key={m.id} m={m} />}
      {m.online && <nav class="tabs" aria-label={'Parts of ' + m.name}>
        {TABS.map(([t, label]) => <a key={t} href={`#/machine/${m.id}/${t}`} aria-current={t === here ? 'page' : undefined}>{label}</a>)}
      </nav>}
      {here === 'models' ? <ModelsTab key={m.id} m={m} />
        : here === 'engines' ? (part ? <EngineSettings key={m.id + part} m={m} id={part} /> : <EnginesTab key={m.id} m={m} />)
        : here === 'updates' ? <UpdatesTab key={m.id} m={m} />
        : here === 'logs' ? <LogsTab key={m.id} m={m} /> : <>
        <section>
          <div class="card" style={{ maxWidth: '520px' }}>
            <div class="break">{s?.model_name || 'No model yet'}{s?.engine && <span class="mut"> · {s.engine}</span>}</div>
            <Readings m={m} />
            <div class="mut sm">{[m.address, s?.version && 'halOS ' + s.version, m.busy ? m.busy + ' requests now' : ''].filter(Boolean).join(' · ')}</div>
          </div>
          {machines[0].id === m.id && m.online && <p><a href={'#/bring/' + m.id}>Copy its users and API keys into Nexus</a></p>}
        </section>
        {m.online && <Internet m={m} />}
        {m.online && <SelfTestPart key={m.id} m={m} />}
        <section>
          <h2>Address</h2>
          <Address m={m} />
        </section>
        <section>
          <h2>Disconnect</h2>
          <p class="mut">The machine’s own users and API keys work again.</p>
          <div><Btn kind="d" run={async () => {
            if (!(await ask(`Disconnect ${m.name}?`, 'Disconnect'))) return
            const r = await api<{ told: boolean }>('DELETE', '/machines/' + m.id)
            if (!r.told) tell(`${m.name} didn’t confirm. On its own page, under Settings, Other machines, press Disconnect.`)
            location.hash = '#/'
          }}>Disconnect</Btn></div>
        </section>
      </>}
    </>
  )
}

/** Whether it gets its downloads from Nexus, for a network without internet. */
function Internet({ m }: { m: Machine }) {
  const set = async (on: boolean) => {
    const text = on
      ? `Send the downloads of ${m.name} through Nexus? It then gets halOS, engines and engine files only from Nexus. Let’s Encrypt and Folding@home stop there, and models come from the Library.`
      : `Let ${m.name} download by itself again? It needs internet for that.`
    if (await ask(text, on ? 'Send through Nexus' : 'Download by itself')) await api('PUT', `/machines/${m.id}/closed`, { on })
  }
  return (
    <section>
      <h2>Internet</h2>
      <p class="mut">{m.closed
        ? 'Its downloads come through Nexus, and it checks them as before. Let’s Encrypt and Folding@home are off. Copy models to it from the Library.'
        : 'For a network without internet: halOS’s updates, engines and engine files then come through Nexus, and the machine checks them as before. Nexus needs the internet, and the machine must reach Nexus on port 8741.'}</p>
      {m.closed && !m.status?.closed && <p class="note wa">The machine says it downloads by itself.</p>}
      <div class="acts start">
        {m.closed && !m.status?.closed && <Btn run={() => api('PUT', `/machines/${m.id}/closed`, { on: true })}>Tell it again</Btn>}
        <Btn run={() => set(!m.closed)}>{m.closed ? 'Let it download by itself' : 'Send downloads through Nexus'}</Btn>
      </div>
    </section>
  )
}

function Address({ m }: { m: Machine }) {
  const [address, setAddress] = useState(m.address)
  return (
    <Form ok="Change address" run={() => api('PUT', '/machines/' + m.id, { address })}>
      <Field label="Address of the machine" value={address} set={setAddress} />
    </Form>
  )
}
