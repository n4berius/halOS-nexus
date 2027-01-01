// The small parts every page is made of.
import type { ComponentChildren } from 'preact'
import { useCallback, useEffect, useRef, useState } from 'preact/hooks'
import { api } from './api'

/** Reads from the server, again every `every` milliseconds if given. */
export function useGet<T>(path: string, every?: number) {
  const [data, setData] = useState<T>()
  const [error, setError] = useState('')
  const reload = useCallback(
    () => api<T>('GET', path).then((d) => { setData(d); setError('') }, (e: Error) => setError(e.message)),
    [path],
  )
  useEffect(() => {
    setData(undefined)
    void reload()
    if (!every) return
    const t = setInterval(reload, every)
    return () => clearInterval(t)
  }, [reload, every])
  return { data, error, reload }
}

interface Question { text: string; ok?: string; answer: (yes: boolean) => void }
let show: (q: Question) => void = () => {}
/** Asks before something is done. */
export const ask = (text: string, ok: string) => new Promise<boolean>((answer) => show({ text, ok, answer }))
/** Says something that has to be read. */
export const tell = (text: string) => show({ text, answer: () => {} })

export function Dialogs() {
  const [q, setQ] = useState<Question>()
  const box = useRef<HTMLDialogElement>(null)
  show = setQ
  useEffect(() => { if (q) box.current?.showModal() }, [q])
  if (!q) return null
  const answer = (yes: boolean) => { q.answer(yes); setQ(undefined) }
  return (
    <dialog ref={box} onCancel={() => answer(false)}>
      <p class="break">{q.text}</p>
      <div class="acts">
        {q.ok && <button type="button" class="b" onClick={() => answer(false)}>Cancel</button>}
        <button type="button" class="b p" onClick={() => answer(true)}>{q.ok ?? 'OK'}</button>
      </div>
    </dialog>
  )
}

/** A button that waits for its action, and says what went wrong. */
export function Btn(p: { run: () => Promise<unknown>; kind?: 'p' | 'd'; label?: string; busy?: string; children: ComponentChildren }) {
  const [busy, setBusy] = useState(false)
  const click = async () => {
    setBusy(true)
    try { await p.run() } catch (e) { tell((e as Error).message) }
    setBusy(false)
  }
  return <button type="button" class={'b ' + (p.kind ?? '')} disabled={busy} aria-label={p.label} onClick={click}>{busy && p.busy ? p.busy + '…' : p.children}</button>
}

export function Form(p: { ok: string; run: () => Promise<unknown>; children: ComponentChildren }) {
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const submit = async (e: Event) => {
    e.preventDefault()
    setBusy(true)
    setError('')
    try { await p.run() } catch (x) { setError((x as Error).message) }
    setBusy(false)
  }
  return (
    <form onSubmit={submit}>
      {p.children}
      {error && <p class="err" role="alert">{error}</p>}
      <button class="b p" disabled={busy}>{p.ok}</button>
    </form>
  )
}

export function Field(p: { label: string; value: string; set: (v: string) => void; type?: 'text' | 'password'; placeholder?: string; auto?: string }) {
  return (
    <label>{p.label}
      <input type={(p.type ?? 'text') as 'text'} value={p.value} placeholder={p.placeholder} autocomplete={p.auto ?? 'off'} autocapitalize="off" spellcheck={false} required onInput={(e) => p.set(e.currentTarget.value)} />
    </label>
  )
}

export const Loading = ({ error }: { error: string }) => (error ? <p class="err" role="alert">{error}</p> : <p class="mut">Loading…</p>)
