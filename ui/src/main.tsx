import '@fontsource/hanken-grotesk/latin-400.css'
import '@fontsource/hanken-grotesk/latin-500.css'
import '@fontsource/hanken-grotesk/latin-700.css'
import '@fontsource/jetbrains-mono/latin-400.css'
import './styles.css'
import { render } from 'preact'
import { useEffect, useState } from 'preact/hooks'
import { api, onSignedOut, type Session } from './api'
import { BringPage } from './bring'
import { LibraryPage } from './library'
import { AddPage, MachinePage, OverviewPage } from './machines'
import { ConnectPage, PasswordPage, UsersPage } from './people'
import { Dialogs, Field, Form, Loading, useGet } from './ui'

const Brand = () => <div class="brand"><img src="/icon.svg" alt="" />halOS Nexus</div>

function Gate({ setup, done }: { setup: boolean; done: () => unknown }) {
  const [name, setName] = useState('')
  const [password, setPassword] = useState('')
  const [code, setCode] = useState('')
  return (
    <main class="narrow">
      <Brand />
      <h1>{setup ? 'Make the admin account' : 'Sign in'}</h1>
      {setup && <p class="mut">This is the first visit. Choose a name and a password for whoever looks after your machines. The setup code is in the log of Nexus: <code>docker compose logs nexus</code> shows it.</p>}
      <Form ok={setup ? 'Create account' : 'Sign in'} run={async () => { await api('POST', setup ? '/setup' : '/login', setup ? { code, name, password } : { name, password }); await done() }}>
        {setup && <Field label="Setup code" value={code} set={setCode} />}
        <Field label="Name" value={name} set={setName} auto="username" />
        <Field label={setup ? 'Password, at least 8 characters' : 'Password'} type="password" value={password} set={setPassword} auto={setup ? 'new-password' : 'current-password'} />
      </Form>
    </main>
  )
}

function useRoute() {
  const read = () => location.hash.replace(/^#\/?/, '')
  const [route, setRoute] = useState(read)
  useEffect(() => {
    const changed = () => { setRoute(read()); scrollTo(0, 0) }
    addEventListener('hashchange', changed)
    return () => removeEventListener('hashchange', changed)
  }, [])
  return route
}

function App() {
  const { data: session, error, reload } = useGet<Session>('/session')
  const [menu, setMenu] = useState(false)
  const route = useRoute()
  useEffect(() => onSignedOut(() => void reload()), [reload])
  useEffect(() => setMenu(false), [route])
  // Kept while it is read again, so that the page doesn't blink.
  const [last, setLast] = useState<Session>()
  useEffect(() => { if (session) setLast(session) }, [session])
  const now = session ?? last
  if (!now) return <main class="narrow"><Loading error={error} /></main>
  if (!now.user) return <Gate setup={now.setup} done={reload} />
  const admin = now.user.role === 'admin'
  const [first = '', id = '', tab = '', part = ''] = route.split('/')
  const places: [string, string][] = [
    ...(admin ? [['', 'Overview'] as [string, string], ['library', 'Library'] as [string, string]] : []),
    ['connect', 'Connect an app'],
    ...(admin ? [['users', 'Users'] as [string, string]] : []),
    ['password', 'Your password'],
  ]
  const here = first === 'machine' || first === 'add' || first === 'bring' ? '' : places.some(([p]) => p === first) ? first : places[0][0]
  return (
    <div class="app">
      <nav class="nav" aria-label="Main">
        <div class="bar1"><Brand /><button type="button" class="b menu" aria-expanded={menu} onClick={() => setMenu(!menu)}>Menu</button></div>
        <div class={'links' + (menu ? ' open' : '')}>
          {places.map(([p, label]) => <a key={p} href={'#/' + p} aria-current={p === here ? 'page' : undefined}>{label}</a>)}
          <div class="foot">
            <span class="mut sm break">{now.user.name} · version {now.version}</span>
            <button type="button" class="b" onClick={() => void api('POST', '/logout').then(() => location.reload())}>Sign out</button>
          </div>
        </div>
      </nav>
      <main>
        {admin && first === 'machine' ? <MachinePage id={id} tab={tab} part={part} />
          : admin && first === 'add' ? <AddPage />
          : admin && first === 'bring' ? <BringPage id={id} />
          : here === 'connect' ? <ConnectPage session={now} />
          : here === 'users' ? <UsersPage session={now} />
          : here === 'library' ? <LibraryPage />
          : here === 'password' ? <PasswordPage />
          : <OverviewPage />}
      </main>
    </div>
  )
}

render(<><App /><Dialogs /></>, document.getElementById('app')!)
