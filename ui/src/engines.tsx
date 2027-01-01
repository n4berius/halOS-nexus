// A machine's engines and their settings, what is wrong with it, its logs and its self-test.
import { useEffect, useRef, useState } from 'preact/hooks'
import { api, type Config, type Engine, type EngineDetail, type Engines, type Estimate, type Logs, type Machine, type Models, type SelfTest, type Setting } from './api'
import { day, gb, on } from './manage'
import { ask, Btn, Loading, tell, useGet } from './ui'

const STATES: Record<string, [string, string]> = { running: ['Working', 'ok'], asleep: ['Asleep', ''], starting: ['Starting', ''], installing: ['Installing', ''], stopped: ['Stopped', ''], failed: ['Failed', 'er'], not_set_up: ['Not set up', ''] }

export function EnginesTab({ m }: { m: Machine }) {
  const { data, error, reload } = useGet<Engines>(on(m, 'engines'), 3000)
  const post = async (path: string, body?: unknown) => { await api('POST', on(m, path), body); await reload() }
  if (!data) return <Loading error={error} />
  const uninstall = async (e: Engine) => {
    const p = await api<{ blocked: string | null; disk: number; models: string[] }>('GET', on(m, `engines/${e.id}/uninstall`))
    if (p.blocked) return tell(p.blocked)
    const left = p.models.length ? ` Its models stay, but nothing else there runs: ${p.models.join(', ')}.` : ''
    if (await ask(`Uninstall ${e.name} from ${m.name}? This frees up to ${gb(p.disk)}.${left}`, 'Uninstall')) await post(`engines/${e.id}/uninstall`)
  }
  const row = (e: Engine) => {
    const [label, kind] = e.installing ? ['Installing', ''] : !e.installed && e.state !== 'failed' ? ['Not installed', ''] : STATES[e.state] ?? [e.state, '']
    const up = e.state === 'running' || e.state === 'asleep' || e.state === 'starting'
    return (
      <div key={e.id}>
        <span class="fill break"><b>{e.name} <span class={'chip ' + kind}>{label}</span>{e.experimental && <span class="chip wa">Experimental</span>}</b>
          <span class="mut sm">{[e.model_name, 'Version ' + e.version, e.installed && e.disk > 0 && gb(e.disk)].filter(Boolean).join(' · ')}</span>
          {e.state === 'failed' || e.installing ? <span class={e.state === 'failed' ? 'err sm' : 'mut sm'}>{e.message}</span> : e.install_error && <span class="err sm">{e.install_error}</span>}
        </span>
        {!e.installed && !e.installing && <Btn label={'Install ' + e.name} run={() => post(`engines/${e.id}/install`)}>Install</Btn>}
        {e.installing && <Btn label={'Cancel installing ' + e.name} run={async () => { await api('DELETE', on(m, `engines/${e.id}/install`)); await reload() }}>Cancel</Btn>}
        {e.installed && (up
          ? <><Btn label={'Restart ' + e.name} run={() => post(`engines/${e.id}/restart`)}>Restart</Btn>
              <Btn label={'Stop ' + e.name} run={async () => { if (await ask(`Stop ${e.name} on ${m.name}? Requests to it will fail.`, 'Stop')) await post(`engines/${e.id}/stop`) }}>Stop</Btn></>
          : <Btn label={'Start ' + e.name} run={() => post(`engines/${e.id}/start`)}>Start</Btn>)}
        {e.state === 'failed' && e.go_back && <Btn run={() => post(`engines/${e.id}/go-back`)}>Go back to {e.go_back.model}</Btn>}
        <a class="b" aria-label={'Settings of ' + e.name} href={`#/machine/${m.id}/engines/${e.id}`}>Settings</a>
        {e.installed && <Btn kind="d" label={'Uninstall ' + e.name} run={() => uninstall(e)}>Uninstall</Btn>}
      </div>
    )
  }
  return (
    <section>
      <div class="rows">{[...data.engines].sort((a, b) => Number(b.installed) - Number(a.installed)).map(row)}</div>
      <p class="mut sm">Update an engine under Updates.</p>
    </section>
  )
}

function Control({ s, value, set }: { s: Setting; value: string; set: (v: string) => void }) {
  const choices = s.kind === 'toggle' ? [{ value: '1', label: 'On' }, { value: '0', label: 'Off' }] : s.kind === 'choice' ? s.choices : null
  const usual = choices?.find((c) => c.value === s.default)?.label ?? s.default
  return (
    <label>{s.label}
      {choices
        ? <select value={value} onChange={(e) => set(e.currentTarget.value)}>
            <option value="">{usual ? `Default (${usual})` : 'Default'}</option>
            {choices.map((c) => <option key={c.value} value={c.value}>{c.label}</option>)}
          </select>
        : <input type={(s.kind === 'number' ? 'number' : 'text') as 'text'} min={s.min} max={s.max} value={value} placeholder={s.default ? 'Default: ' + s.default : 'Default'} autocapitalize="off" spellcheck={false} onInput={(e) => set(e.currentTarget.value)} />}
      {s.help && <span class="mut sm">{s.help}</span>}
    </label>
  )
}

export function EngineSettings({ m, id }: { m: Machine; id: string }) {
  const { data, error, reload } = useGet<EngineDetail>(on(m, 'engines/' + id))
  const { data: models } = useGet<Models>(on(m, 'models'))
  const [chosen, setChosen] = useState<Config | null>(null)
  const [estimate, setEstimate] = useState<Estimate | null>(null)
  const [all, setAll] = useState(false)
  const config = chosen ?? data?.config
  const now = config && JSON.stringify(config)
  // What it would take of the memory, asked once typing pauses.
  useEffect(() => {
    if (!now) return
    let live = true
    const t = setTimeout(() => api<Estimate>('POST', on(m, `engines/${id}/estimate`), JSON.parse(now)).then((e) => live && setEstimate(e), () => live && setEstimate(null)), 300)
    return () => { live = false; clearTimeout(t) }
  }, [now, id])
  if (!data || !models || !config) return <Loading error={error} />
  const mine = models.installed.filter((x) => x.engine === id && x.kind === 'main' && !x.cant_run)
  const format = mine.find((x) => x.id === config.model)?.format
  const settings = data.settings.filter((s) => !s.only || s.only === format)
  const shown = settings.filter((s) => all || !s.advanced || config.values[s.key] !== undefined)
  const change = (part: Partial<Config>) => setChosen({ ...config, ...part })
  const set = (key: string) => (v: string) => {
    const values = { ...config.values }
    if (v === '') delete values[key]
    else values[key] = v
    change({ values })
  }
  const npu = data.modes.find((x) => x.id === config.mode)?.npu
  const save = async () => {
    const r = await api<{ restarted: boolean }>('PUT', on(m, `engines/${id}/config`), config)
    setChosen(null)
    await reload()
    tell(r.restarted ? 'Saved. The engine is restarting.' : 'Saved.')
  }
  return (
    <>
      <p><a href={`#/machine/${m.id}/engines`}>← All engines</a></p>
      <section class="settings">
        <h2>{data.name} settings</h2>
        <label>Model
          <select value={config.model ?? ''} onChange={(e) => change({ model: e.currentTarget.value || null })}>
            <option value="">None chosen</option>
            {mine.map((x) => <option key={x.id} value={x.id}>{x.name}</option>)}
          </select>
        </label>
        {!mine.length && <p class="mut sm">Download a model for it under Models first.</p>}
        {data.modes.length > 1 && <label>Runs on
          <select value={config.mode} onChange={(e) => change({ mode: e.currentTarget.value })}>
            {data.modes.map((x) => <option key={x.id} value={x.id}>{x.name}</option>)}
          </select>
        </label>}
        {npu && data.npu_models.filter((x) => x.installed).map((x) => (
          <label key={x.id} class="pick"><input type="checkbox" checked={config.npu_models.includes(x.id)} onChange={(e) => change({ npu_models: e.currentTarget.checked ? [...config.npu_models, x.id] : config.npu_models.filter((i) => i !== x.id) })} /><span>{x.name}</span></label>
        ))}
        {shown.map((s) => <Control key={s.key} s={s} value={config.values[s.key] ?? ''} set={set(s.key)} />)}
        {shown.length < settings.length && <div class="acts start"><button type="button" class="b" onClick={() => setAll(true)}>Show all {settings.length} settings</button></div>}
        {estimate && <p class={'note ' + (estimate.verdict === 'too_big' ? 'er' : estimate.verdict === 'tight' ? 'wa' : '')}>{estimate.text}</p>}
        <div class="acts start">
          <Btn kind="p" run={save}>Save</Btn>
          {data.recommended && <button type="button" class="b" onClick={() => setChosen(data.recommended)}>Use recommended</button>}
        </div>
      </section>
    </>
  )
}

/** What the machine's own bell shows. */
export function Alerts({ m }: { m: Machine }) {
  const { data, reload } = useGet<Engines>(on(m, 'engines'), 10000)
  return (
    <>
      {data?.alerts.map((a) => (
        <div key={a.id} class={'note alert ' + (a.level === 'error' ? 'er' : a.level === 'warning' ? 'wa' : '')}>
          <span class="fill break"><b>{a.title}</b> {a.text}</span>
          <Btn label={'Dismiss: ' + a.title} run={async () => { await api('POST', on(m, `alerts/${a.id}/dismiss`)); await reload() }}>Dismiss</Btn>
        </div>
      ))}
    </>
  )
}

export function AlertCount({ m }: { m: Machine }) {
  const { data } = useGet<Engines>(on(m, 'engines'), 15000)
  const n = data?.alerts.length
  return n ? <span class="chip wa">{n === 1 ? '1 alert' : n + ' alerts'}</span> : null
}

export function LogsTab({ m }: { m: Machine }) {
  const [source, setSource] = useState('halos')
  const [debug, setDebug] = useState(false)
  const { data, error, reload } = useGet<Logs>(on(m, 'logs') + `?source=${encodeURIComponent(source)}&debug=${debug ? 1 : 0}`, 5000)
  const [sources, setSources] = useState<Logs['sources']>([])
  useEffect(() => { if (data) setSources(data.sources) }, [data])
  const box = useRef<HTMLPreElement>(null)
  useEffect(() => { if (box.current) box.current.scrollTop = box.current.scrollHeight }, [data?.text])
  const clear = async () => {
    if (!(await ask(`Delete every log on ${m.name} for good? Download the report first if something went wrong.`, 'Clear logs'))) return
    await api('DELETE', on(m, 'logs'))
    await reload()
  }
  return (
    <section>
      <label>Which log
        <select value={source} onChange={(e) => setSource(e.currentTarget.value)}>
          {(sources.length ? sources : [{ id: 'halos', name: 'halOS' }]).map((s) => <option key={s.id} value={s.id}>{s.name}</option>)}
        </select>
      </label>
      <label class="pick"><input type="checkbox" checked={debug} onChange={(e) => setDebug(e.currentTarget.checked)} /><span>Debug: show every line, not only warnings and errors</span></label>
      {!data ? <Loading error={error} /> : data.text ? <pre ref={box} class="log" tabIndex={0}>{data.text}</pre> : <p class="mut">{debug ? 'This log is empty.' : 'No warnings or errors here.'}</p>}
      <p class="mut sm">{data?.size && `Logs take up ${data.size}. `}The report holds all of them, with keys, passwords, addresses and names taken out. Look through it before you post it anywhere public.</p>
      <div class="acts start">
        <a class="b" href={'/api' + on(m, 'logs/report')} download="halos-report.txt">Download report</a>
        <Btn kind="d" run={clear}>Clear logs</Btn>
      </div>
    </section>
  )
}

const RESULTS = { problem: ['Problem', 'er'], works: ['Works', 'ok'], skipped: ['Not checked', ''] } as const
const ORDER = { problem: 0, works: 1, skipped: 2 } as const

export function SelfTestPart({ m }: { m: Machine }) {
  const { data, error, reload } = useGet<SelfTest>(on(m, 'self-test'), 3000)
  const [sleep, setSleep] = useState(true)
  const [sound, setSound] = useState(true)
  const [engines, setEngines] = useState(true)
  const extra = data && (data.other_engines.length > 0 || data.pictures)
  const r = data?.report
  return (
    <section>
      <h2>Self-test</h2>
      <p class="mut">Tries the model, power readings, drives, sleep and sound on the machine, and says what works. It erases and downloads nothing.</p>
      {!data ? <Loading error={error} /> : data.step ? <p role="status"><b>{data.step}</b> This takes a few minutes. You can leave this page.</p> : <>
        {data.can_sleep && <label class="pick"><input type="checkbox" checked={sleep} onChange={(e) => setSleep(e.currentTarget.checked)} /><span>Test sleep and wake. Requests wait while the model starts again.</span></label>}
        {data.swap_for_sound && <label class="pick"><input type="checkbox" checked={sound} onChange={(e) => setSound(e.currentTarget.checked)} /><span>Test sound with {data.swap_for_sound}. It takes your model’s place for a few minutes.</span></label>}
        {extra && <label class="pick"><input type="checkbox" checked={engines} onChange={(e) => setEngines(e.currentTarget.checked)} /><span>Try {[...data.other_engines, ...(data.pictures ? ['pictures'] : [])].join(', ')} too. Requests fail meanwhile.</span></label>}
        <div class="acts start"><Btn run={async () => { await api('POST', on(m, 'self-test'), { sleep: data.can_sleep && sleep, sound: !!data.swap_for_sound && sound, engines: !!extra && engines }); await reload() }}>{r ? 'Test again' : 'Start the self-test'}</Btn></div>
      </>}
      {r && !!r.checks.length && <>
        <p class="mut sm">{data?.step ? 'So far.' : `Tested ${day(r.at)}.${r.finished ? '' : ' It was cut off.'}`}</p>
        <div class="rows">{[...r.checks].sort((a, b) => ORDER[a.result] - ORDER[b.result]).map((c, i) => (
          <div key={i}>
            <span class="fill break"><b>{c.title}</b><span class="mut sm">{c.text}</span>{c.log && <pre class="log">{c.log.join('\n')}</pre>}</span>
            <span class={'chip ' + RESULTS[c.result]?.[1]}>{RESULTS[c.result]?.[0]}</span>
          </div>
        ))}</div>
      </>}
    </section>
  )
}
