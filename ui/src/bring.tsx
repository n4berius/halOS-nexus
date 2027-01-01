// Copying the users and API keys of the first machine into Nexus, as far as the admin ticks them.
import { useEffect, useState } from 'preact/hooks'
import { api } from './api'
import { Btn, Loading, tell, useGet } from './ui'

interface Person { name: string; admin: boolean; limited: boolean; here: boolean; no: string | null; pick: boolean }
interface Key { id: string; name: string; owner: string; mine: boolean; limited: boolean; no: string | null; pick: boolean }
interface Found { list: string; users: Person[]; keys: Key[] }

function Row(p: { on: boolean; set: (on: boolean) => void; off: boolean; name: string; notes: (string | false)[] }) {
  return (
    <label class="pick">
      <input type="checkbox" checked={p.on && !p.off} disabled={p.off} onChange={(e) => p.set(e.currentTarget.checked)} />
      <span class="break"><b>{p.name}</b>{p.notes.filter(Boolean).map((n) => <span key={String(n)} class="mut sm">{n}</span>)}</span>
    </label>
  )
}

export function BringPage({ id }: { id: string }) {
  const { data, error } = useGet<Found>(`/machines/${id}/bring`)
  const [users, setUsers] = useState(new Set<string>())
  const [keys, setKeys] = useState(new Set<string>())
  useEffect(() => {
    if (!data) return
    setUsers(new Set(data.users.filter((u) => u.pick).map((u) => u.name)))
    setKeys(new Set(data.keys.filter((k) => k.pick).map((k) => k.id)))
  }, [data])
  const flip = (was: Set<string>, what: string, on: boolean) => {
    const next = new Set(was)
    if (on) next.add(what)
    else next.delete(what)
    return next
  }
  if (!data) return <><div class="head"><h1>Users and API keys</h1></div><Loading error={error} />{error && <p><a href="#/">Go to Overview</a></p>}</>
  // A key needs its person: one who comes along, or who is here already and is ticked.
  const alone = (k: Key) => !k.mine && !users.has(k.owner)
  const chosen = data.keys.filter((k) => !k.no && !alone(k) && keys.has(k.id)).map((k) => k.id)
  return (
    <>
      <div class="head"><h1>Users and API keys</h1></div>
      <section>
        <p>The machine is connected. Copy what you tick into Nexus: people sign in here with the same password, and programs keep their key and only need Nexus’s address.</p>
        <p class="mut sm">Nothing changes on the machine. Limits, prices, chats and memories are not copied.</p>
        {!data.users.length && !data.keys.length && <p class="mut">There is nothing new to copy.</p>}
        {!!data.users.length && <h2>Users</h2>}
        {data.users.map((u) => <Row key={u.name} name={u.name} off={!!u.no} on={users.has(u.name)} set={(on) => setUsers(flip(users, u.name, on))} notes={[
          u.no ?? false,
          u.here && 'There is a user of this name here. Ticked, their keys go to that account, and its password stays.',
          u.admin && 'An admin there: would be an admin of Nexus, and so of every machine.',
          u.limited && 'Has a limit there. Nexus has no limits yet.',
        ]} />)}
        {!!data.keys.length && <h2>API keys</h2>}
        {data.keys.map((k) => <Row key={k.id} name={k.name} off={!!k.no || alone(k)} on={keys.has(k.id)} set={(on) => setKeys(flip(keys, k.id, on))} notes={[
          k.mine ? 'Becomes your key' : 'Of ' + k.owner,
          k.no ?? (alone(k) && 'Tick its user first.'),
          k.limited && 'Has a limit there. Without one here.',
        ]} />)}
      </section>
      <div class="acts">
        <a class="b" href="#/">Not now</a>
        <Btn kind="p" run={async () => {
          const done = await api<{ users: number; keys: number }>('POST', `/machines/${id}/bring`, { list: data.list, users: [...users], keys: chosen })
          tell(`Copied: ${done.users} ${done.users === 1 ? 'user' : 'users'} and ${done.keys} ${done.keys === 1 ? 'key' : 'keys'}.`)
          location.hash = '#/'
        }}>Copy into Nexus</Btn>
      </div>
    </>
  )
}
