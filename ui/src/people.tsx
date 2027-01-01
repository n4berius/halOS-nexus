// The address for apps, keys, users and your own password.
import { useState } from 'preact/hooks'
import { api, type Key, type Session, type User } from './api'
import { ask, Btn, Field, Form, Loading, useGet } from './ui'

const day = (t: number) => new Date(t * 1000).toLocaleDateString()

export function ConnectPage({ session }: { session: Session }) {
  const { data: keys, error, reload } = useGet<Key[]>('/keys', 5000)
  const [name, setName] = useState('')
  const [secret, setSecret] = useState('')
  const address = location.origin + '/v1'
  return (
    <>
      <div class="head"><h1>Connect an app</h1></div>
      <section>
        <p>Give your app this address, and a key from below. It then reaches the models of all your machines.</p>
        <Copy text={address} />
      </section>
      <section>
        <h2>Keys</h2>
        {secret && <div class="note"><p>Copy the key now. It isn’t shown again.</p><Copy text={secret} /></div>}
        {!keys ? <Loading error={error} /> : !keys.length ? <p class="mut">No keys yet.</p> : (
          <div class="rows">
            {keys.map((k) => (
              <div key={k.id}>
                <span class="fill">
                  <b>{k.name}</b> <span class="mono">…{k.hint}</span>
                  <div class="mut sm">{[session.user?.role === 'admin' && k.owner, `${k.requests} requests`, k.last_used ? 'last used ' + day(k.last_used) : 'never used'].filter(Boolean).join(' · ')}</div>
                </span>
                <Btn kind="d" label={'Delete the key ' + k.name} run={async () => { if (await ask(`Delete the key ${k.name}? Apps that use it stop working.`, 'Delete')) { await api('DELETE', '/keys/' + k.id); await reload() } }}>Delete</Btn>
              </div>
            ))}
          </div>
        )}
        <Form ok="Make a key" run={async () => { setSecret((await api<{ secret: string }>('POST', '/keys', { name })).secret); setName(''); await reload() }}>
          <Field label="What is it for?" value={name} set={setName} placeholder="My laptop" />
        </Form>
      </section>
    </>
  )
}

function Copy({ text }: { text: string }) {
  const [done, setDone] = useState(false)
  // Browsers give a page the clipboard only over https. Without it, the text is selected by hand.
  return (
    <div class="copy">
      <code class="mono fill" style={{ userSelect: 'all' }}>{text}</code>
      {navigator.clipboard && <button type="button" class="b" onClick={() => navigator.clipboard.writeText(text).then(() => setDone(true))}>{done ? 'Copied' : 'Copy'}</button>}
    </div>
  )
}

export function UsersPage({ session }: { session: Session }) {
  const { data: users, error, reload } = useGet<User[]>('/users')
  const [name, setName] = useState('')
  const [password, setPassword] = useState('')
  const [role, setRole] = useState('user')
  return (
    <>
      <div class="head"><h1>Users</h1></div>
      <section>
        <p class="mut">People who sign in here and make their own keys. Admins also manage machines and users.</p>
        {!users ? <Loading error={error} /> : (
          <div class="rows">
            {users.map((u) => (
              <div key={u.name}>
                <span class="fill"><b>{u.name}</b> <span class="mut sm">{u.role === 'admin' ? 'Admin' : 'User'}, since {day(u.created)}</span></span>
                {u.name !== session.user?.name && <Btn kind="d" label={'Remove ' + u.name} run={async () => { if (await ask(`Remove ${u.name}? Their keys stop working.`, 'Remove')) { await api('DELETE', '/users/' + encodeURIComponent(u.name)); await reload() } }}>Remove</Btn>}
              </div>
            ))}
          </div>
        )}
      </section>
      <section>
        <h2>Add a user</h2>
        <Form ok="Add" run={async () => { await api('POST', '/users', { name, password, role }); setName(''); setPassword(''); await reload() }}>
          <Field label="Name" value={name} set={setName} />
          <Field label="Password, at least 8 characters" type="password" value={password} set={setPassword} auto="new-password" />
          <label>Role
            <select value={role} onChange={(e) => setRole(e.currentTarget.value)}>
              <option value="user">User</option>
              <option value="admin">Admin</option>
            </select>
          </label>
        </Form>
      </section>
    </>
  )
}

export function PasswordPage() {
  const [old, setOld] = useState('')
  const [next, setNext] = useState('')
  const [done, setDone] = useState(false)
  return (
    <>
      <div class="head"><h1>Your password</h1></div>
      <section>
        {done && <p class="note">Your password is changed. Other browsers are signed out.</p>}
        <Form ok="Change password" run={async () => { await api('POST', '/password', { old, new: next }); setOld(''); setNext(''); setDone(true) }}>
          <Field label="Password now" type="password" value={old} set={setOld} auto="current-password" />
          <Field label="New password, at least 8 characters" type="password" value={next} set={setNext} auto="new-password" />
        </Form>
      </section>
    </>
  )
}
