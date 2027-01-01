// Opens every page at the width of a phone and of a computer, light and dark. Fails when something
// sticks out sideways. SHOTS=DIR keeps the pictures, ONLY=name looks at one page. Run by tests/halos.py.
const { mkdirSync } = require('node:fs')
const { chromium } = require('playwright')

const { NEXUS, PASSWORD, MACHINE, SHOTS, ONLY } = process.env

;(async () => {
  const browser = await chromium.launch()
  const problems = []
  if (SHOTS) mkdirSync(SHOTS, { recursive: true })
  for (const [width, height, scheme] of [[360, 760, 'dark'], [360, 760, 'light'], [1280, 800, 'dark'], [1280, 800, 'light']]) {
    const page = await browser.newPage({ viewport: { width, height }, colorScheme: scheme, deviceScaleFactor: 2 })
    page.on('pageerror', (e) => problems.push(e.message))
    const look = async (name) => {
      await page.waitForFunction(() => !document.body.innerText.includes('Loading…'))
      const over = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)
      if (over > 0) problems.push(`${name} at ${width}px sticks out by ${over}px`)
      if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}-${width}-${scheme}.png`, fullPage: true })
    }
    await page.goto(NEXUS)
    await page.getByRole('heading', { name: 'Sign in' }).waitFor()
    await look('sign-in')
    await page.getByLabel('Name').fill('sam')
    await page.getByLabel('Password').fill(PASSWORD)
    await page.getByRole('button', { name: 'Sign in' }).click()
    // Signed in, before going anywhere else.
    await page.getByRole('heading', { name: 'Overview' }).waitFor()
    for (const [name, hash, heading] of [['overview', '', 'Overview'], ['machine', 'machine/' + MACHINE, null], ['engines', 'machine/' + MACHINE + '/engines', null], ['settings', 'machine/' + MACHINE + '/engines/halogen', null], ['updates', 'machine/' + MACHINE + '/updates', null], ['logs', 'machine/' + MACHINE + '/logs', null], ['status', 'machine/' + MACHINE + '/status', null], ['add', 'add', 'Add a machine'], ['library', 'library', 'Library'], ['connect', 'connect', 'Connect an app'], ['users', 'users', 'Users'], ['password', 'password', 'Your password']].filter((p) => !ONLY || p[0] === ONLY)) {
      await page.goto(`${NEXUS}/#/${hash}`)
      await page.getByRole('heading', { level: 1, ...(heading ? { name: heading } : {}) }).waitFor()
      if (name === 'machine') await page.getByText('In use').waitFor()
      if (name === 'updates') await page.getByRole('heading', { name: 'Engines' }).waitFor()
      if (name === 'overview') {
        await page.getByRole('heading', { name: 'Machines' }).waitFor()
        await page.getByText(/^\d+ alerts?$/).first().waitFor()
      }
      if (name === 'engines') await page.getByRole('link', { name: 'Settings of llama.cpp' }).waitFor()
      if (name === 'settings') await page.getByRole('button', { name: 'Save' }).waitFor()
      if (name === 'logs') await page.getByRole('link', { name: 'Download report' }).waitFor()
      if (name === 'status') await page.getByRole('heading', { name: 'Self-test' }).waitFor()
      await look(name)
      // What only opens on a press.
      if (name === 'library') {
        await page.getByRole('button', { name: 'Add an SMB share' }).click()
        await page.getByRole('dialog').waitFor()
        await look('add-share')
        await page.getByRole('button', { name: 'Cancel', exact: true }).click()
      }
      if (name === 'machine') {
        await page.getByLabel('Find a model').fill('Ajax')
        await page.getByRole('button', { name: 'Download Ajax 9B' }).click()
        await page.getByRole('dialog').waitFor()
        await look('warning')
        await page.getByRole('button', { name: 'Cancel', exact: true }).click()
      }
      if (name === 'updates') {
        await page.getByRole('button', { name: 'Update halOS' }).click()
        await page.getByLabel('Restart at a time I choose').check()
        await look('install')
        await page.getByRole('button', { name: 'Cancel', exact: true }).click()
      }
    }
    await page.close()
  }
  await browser.close()
  if (problems.length) {
    console.error(problems.join('\n'))
    process.exit(1)
  }
})()
