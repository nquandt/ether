#!/usr/bin/env node
// Fills a test or demo deployment with demo data, so every page of the web
// app has something to show: a project "Ether Test" with work items in every
// state, threads with long and short histories (questions, a plan, a failed
// run, PR cards in each state), Inbox items of each kind, a schedule and a
// trigger, agents, members, and personal Assistant threads.
//
//   ETHER_URL=http://127.0.0.1:4850 ETHER_SESSION=<cookie> \
//     node scripts/seed-demo.mjs <owner>/<repo>        # seed (again)
//   node scripts/seed-demo.mjs --remove                # remove the demo data
//
// Sign-in comes from the environment, never the command line:
// - ETHER_SESSION: the value of the `ether_session` cookie of an owner (copy
//   it from the browser's dev tools), or
// - ETHER_CLAIM_CODE: a one-time owner code (from `ether up`, or
//   `ether claim` on the node's machine); the script signs in with it.
//
// The node must run with `--allow-seed` (`ether up --allow-seed` or
// `ether node run --allow-seed`): the script uses the public API
// (web/openapi.json) where it can make a state honestly (agents, a project,
// members, work items) and the seed-only path `/api/seed` for what only a
// real run makes (threads, messages, steps, runs, PR cards, Inbox items).
// Every object it makes is marked as seeded; `--remove` deletes exactly
// them. A project "Ether Test" that exists already is reused and kept.
//
// Seeded objects are for display only: no node runs a seeded run, the PR
// loop never asks GitHub about a seeded PR card, and seeded schedules and
// triggers never fire. PR cards use demo numbers (9001 and up) and the
// title says "(demo)"; the script never calls GitHub. Seeding runs the
// removal first, so a second run replaces the demo data.

import { crc32, deflateSync } from 'node:zlib';

const base = (process.env.ETHER_URL || 'http://127.0.0.1:4848').replace(/\/$/, '');
const args = process.argv.slice(2);
const remove = args.includes('--remove');
const repo = args.find((a) => !a.startsWith('--'));
const projectName = 'Ether Test';

if (!remove && !/^[\w.-]+\/[\w.-]+$/.test(repo || '')) {
  console.error('usage: node scripts/seed-demo.mjs <owner>/<repo> | --remove');
  console.error('env: ETHER_URL, and ETHER_SESSION or ETHER_CLAIM_CODE');
  process.exit(2);
}

// ---- HTTP ----

function cookieOf(res) {
  const c = res.headers.get('set-cookie');
  const m = c && /ether_session=([^;]+)/.exec(c);
  return m ? m[1] : null;
}

async function call(session, method, path, body) {
  const res = await fetch(base + path, {
    method,
    headers: {
      ...(session ? { cookie: `ether_session=${session}` } : {}),
      ...(body !== undefined ? { 'content-type': 'application/json' } : {}),
    },
    body: body !== undefined ? JSON.stringify(body) : undefined,
  });
  const text = await res.text();
  let json = null;
  try {
    json = text ? JSON.parse(text) : null;
  } catch {
    json = text;
  }
  if (!res.ok) {
    const msg = json && json.message ? json.message : text;
    throw new Error(`${method} ${path}: ${res.status} ${msg}`);
  }
  return { json, cookie: cookieOf(res) };
}

let session = process.env.ETHER_SESSION || null;
const api = async (method, path, body) => (await call(session, method, `/api/v1${path}`, body)).json;
const seed = async (body) => (await call(session, 'POST', '/api/seed', body)).json;

async function signIn() {
  if (session) return;
  const code = process.env.ETHER_CLAIM_CODE;
  if (!code) {
    console.error('Set ETHER_SESSION (an owner session cookie) or ETHER_CLAIM_CODE.');
    process.exit(2);
  }
  const r = await call(null, 'POST', '/api/v1/claim', { code, name: 'Owner' });
  session = r.cookie;
}

// ---- Demo data ----

const now = Date.now();
const min = 60_000;
const hour = 60 * min;
const day = 24 * hour;
const at = (ago) => now - ago;

/**
 * A PNG with bars, for the demo of an image that an agent made: `rows` pixel
 * rows of `width` colors each.
 */
function png(width, height, color) {
  const raw = Buffer.alloc(height * (width * 3 + 1));
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) raw.set(color(x, y), y * (width * 3 + 1) + 1 + x * 3);
  }
  const part = (type, data) => {
    const body = Buffer.concat([Buffer.from(type), data]);
    const size = Buffer.alloc(4);
    size.writeUInt32BE(data.length);
    const sum = Buffer.alloc(4);
    sum.writeUInt32BE(crc32(body));
    return Buffer.concat([size, body, sum]);
  };
  const head = Buffer.alloc(13);
  head.writeUInt32BE(width, 0);
  head.writeUInt32BE(height, 4);
  // 8 bits for each of red, green and blue.
  head.set([8, 2, 0, 0, 0], 8);
  return Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), part('IHDR', head), part('IDAT', deflateSync(raw)), part('IEND', Buffer.alloc(0))]);
}

const sid = (what) => `seed-${what}`;

/** A PR card with a demo number: never a real PR. */
function pr(number, title, branch, state, checks, review = 'none', extra = {}) {
  return {
    number,
    url: `#demo-pr-${number}`,
    title: `${title} (demo)`,
    branch,
    state,
    checks,
    failed_checks: [],
    check_counts: checks === 'none' ? null : { passed: 5, failed: 0, running: 0, total: 5 },
    review_comments: 0,
    review,
    auto_fix: false,
    ...extra,
  };
}

/** What a run did outside its sandbox, for Settings, Audit. */
function audit(add, key, run, end, pr) {
  const model = (seq, x) =>
    add('gwcall', {
      id: sid(`gw-${key}-${seq}`),
      run,
      seq,
      kind: 'anthropic',
      path: 'v1/messages',
      request_bytes: 18_000 * seq,
      status: 200,
      ms: 1400,
      model: 'demo-model',
      input_tokens: 2100,
      output_tokens: 640,
      cache_read_tokens: 11_500,
      cache_write_tokens: 900,
      cost_micros: 22_800,
      created: end - (10 - seq) * min,
      ...x,
    });
  const git = (seq, op, x) =>
    add('gitcall', {
      id: sid(`git-${key}-${seq}`),
      run,
      epoch: 1,
      seq,
      op,
      service: op === 'push' ? 'receive-pack' : 'upload-pack',
      repo: 'github.com/example/demo',
      refs: [],
      bytes_in: 900,
      bytes_out: 420_000,
      status: 200,
      result: 'ok',
      ms: 800,
      created: end - (12 - seq * 5) * min,
      ...x,
    });
  const egress = (seq, host, x) =>
    add('egresscall', {
      id: sid(`eg-${key}-${seq}`),
      run,
      seq,
      host,
      port: 443,
      mode: 'pass',
      result: 'ok',
      bytes_up: 2_400,
      bytes_down: 1_900_000,
      created: end - (9 - seq) * min,
      ...x,
    });
  git(1, 'fetch');
  model(1);
  egress(1, 'registry.npmjs.org');
  egress(2, 'files.example.com', { result: 'refused: this host is not on the list', bytes_up: 0, bytes_down: 0 });
  model(2, { status: 429, input_tokens: null, output_tokens: null, cache_read_tokens: null, cache_write_tokens: null, cost_micros: null });
  model(3);
  if (pr) git(2, 'push', { refs: [`${'0'.repeat(40)} ${'a'.repeat(40)} refs/heads/${pr.branch}`], result: `ok refs/heads/${pr.branch}` });
}

async function main() {
  await signIn();
  const me = (await api('GET', '/me')).person;
  if (!me.owner) throw new Error('sign in as an owner');

  // Always start clean: remove the demo data of an earlier run.
  const { removed } = (await call(session, 'DELETE', '/api/seed')).json;
  if (remove) {
    console.log(`Removed ${removed} demo objects.`);
    return;
  }
  if (removed) console.log(`Removed ${removed} demo objects of an earlier run.`);

  const setup = await api('GET', '/setup');
  if (!setup.mode) await api('PATCH', '/deployment', { mode: 'team' });
  const marks = [];

  // A shared model for the agents: an existing one, else an Echo model.
  const backends = await api('GET', '/backends');
  let backend = backends.find((b) => !b.person && !['pi_login', 'github_copilot'].includes(b.kind));
  if (!backend) {
    backend = await api('POST', '/backends', {
      name: 'Echo (demo)',
      kind: 'echo',
      models: ['echo'],
      default_model: 'echo',
    });
    marks.push({ space: 'deployment', kind: 'backend', id: backend.id });
  }

  // Agents.
  const rook = await api('POST', '/agents', {
    name: 'Rook',
    persona: 'Careful reviewer-minded coder. Small PRs, tests first. (demo agent)',
    backend: backend.id,
    projects: [],
    budget_cents: 2000,
  });
  const wren = await api('POST', '/agents', {
    name: 'Wren',
    persona: 'Fast on docs, scripts and CI. (demo agent)',
    backend: backend.id,
    projects: [],
    budget_cents: 500,
  });
  marks.push({ space: 'team', kind: 'agent', id: rook.id }, { space: 'team', kind: 'agent', id: wren.id });

  // The project: reuse "Ether Test", else make it.
  const projects = await api('GET', '/projects');
  let project = projects.find((p) => p.name === projectName && !p.archived);
  if (!project) {
    project = await api('POST', '/projects', {
      name: projectName,
      key: 'ETT',
      host: 'github',
      repo,
      default_branch: 'main',
      agent: rook.id,
    });
    marks.push({ space: 'team', kind: 'project', id: project.id });
  }
  const projectRepo = project.repos?.[0]?.name || repo;
  if (projectRepo !== repo) console.log(`Reusing project "${projectName}" (repo ${projectRepo}).`);
  // The API gives a list of repositories; the demo has one.
  project.repo = projectRepo;
  await api('PATCH', `/agents/${rook.id}`, { projects: [project.id] });
  await api('PATCH', `/agents/${wren.id}`, { projects: [project.id] });

  // Members: real people through invites, signed out at once.
  const people = {};
  for (const name of ['Mira', 'Theo']) {
    const inv = await api('POST', '/invites');
    const r = await call(null, 'POST', '/api/v1/claim', { code: inv.code, name });
    people[name] = r.json;
    marks.push({ space: 'deployment', kind: 'person', id: r.json.id });
    await call(r.cookie, 'POST', '/api/v1/sign-out');
    if (project.acts_as.kind === 'agent') {
      await api('PATCH', `/projects/${project.id}`, { add_member: r.json.id });
    }
  }

  // Work items through the public API; the seed links them to threads.
  const item = async (title, body, assignee) => {
    const w = await api('POST', '/work', { project: project.id, title, body, assignee });
    marks.push({ space: 'team', kind: 'workitem', id: w.id });
    return w;
  };
  const todo = [
    await item('Add a dark mode toggle to the settings page', 'Follow the system by default; remember the choice per device.', { kind: 'agent', agent: rook.id }),
    await item('Document the release checklist', '', { kind: 'person', person: me.id }),
    await item('Rate-limit the sign-in endpoint', 'Five tries a minute per address, then a 429 with Retry-After.'),
  ];
  const linked = {};
  for (const k of ['ask', 'plan', 'failed', 'pending', 'cifail', 'review', 'approved', 'changes', 'merged', 'mira']) {
    linked[k] = await item(`(placeholder ${k})`, '');
  }
  await seed({ mark: marks });

  // ---- Threads of the project (team space) ----
  const put = [];
  const team = (kind, data) => put.push({ space: 'team', kind, data });
  const mine = (kind, data) => put.push({ space: 'me', kind, data });
  const node = 'demo-node';
  const agentActs = (a) => ({ kind: 'agent', agent: a.id });

  // Each project and each person's space counts its own runs.
  const count = { team: 30, me: 0 };

  function thread(space, key, o) {
    const id = sid(`th-${key}`);
    const runId = o.run ? sid(`run-${key}`) : null;
    const add = space === 'team' ? team : mine;
    const msgs = o.messages || [];
    const last = msgs.length ? msgs[msgs.length - 1][2] : o.ago || hour;
    add('thread', {
      id,
      space: '',
      project: space === 'team' ? project.id : null,
      repo: space === 'team' ? projectRepo : o.repo || null,
      title: o.title,
      created_by: o.by || me.id,
      worker: o.worker,
      state: o.state,
      run: runId,
      work_item: o.item ? o.item.id : null,
      pr: o.pr || null,
      created: at(msgs.length ? msgs[0][2] : last),
      updated: at(last),
    });
    msgs.forEach(([who, body, ago], i) => {
      const person = who === 'me' ? me : who === 'Mira' || who === 'Theo' ? people[who] : null;
      add('message', {
        id: sid(`msg-${key}-${i}`),
        thread: id,
        author: person ? 'person' : who === 'system' ? 'system' : 'agent',
        author_id: person ? person.id : who === 'system' ? 'ether' : o.agent ? o.agent.id : 'assistant',
        author_name: person ? person.name : who === 'system' ? 'Ether' : o.worker,
        body,
        from: i === 1 && who === 'me' && o.phone ? 'phone' : null,
        created: at(ago),
      });
    });
    if (o.run) {
      const r = o.run;
      add('run', {
        id: runId,
        number: ++count[space],
        space: '',
        thread: id,
        project: space === 'team' ? project.id : null,
        acts_as: o.agent ? agentActs(o.agent) : { kind: 'owner', person: me.id },
        worker: o.worker,
        backend: backend.id,
        model: 'demo-model',
        state: r.state,
        step: (r.steps || []).length,
        plan: r.plan || [],
        holder: '',
        holder_name: r.node || '',
        lease_epoch: 0,
        lease_until: 0,
        repo: space === 'team' ? projectRepo : o.repo || null,
        base: 'main',
        branch: o.pr ? o.pr.branch : r.branch || null,
        pr: o.pr || null,
        changes: r.changes || null,
        spent_cents: r.spent ?? 37,
        tokens: r.tokens ?? 48_200,
        question: r.question || null,
        error: r.error || null,
        activity: r.activity || null,
        // The branch of its repository on the host, the start of its sandbox
        // and why it failed.
        ...(r.on_host
          ? {
              repos: [
                {
                  host: 'github',
                  name: project.repo,
                  folder: project.repo.split('/')[1],
                  base: 'main',
                  branch: r.branch,
                  changes: r.changes || null,
                  ...r.on_host,
                },
              ],
            }
          : {}),
        start: r.start || null,
        failure: r.failure || null,
        tries: r.tries || [],
        started: at(r.started || last + 10 * min),
        updated: at(last),
        fix_runs: r.fix_runs || 0,
        parked: r.parked || false,
      });
      (r.steps || []).forEach(([kind, title, detail, ago], i) => {
        add('step', {
          id: sid(`step-${key}-${i}`),
          run: runId,
          seq: i + 1,
          kind,
          title,
          detail: detail || null,
          node,
          created: at(ago),
        });
      });
      if (r.diff) add('diff', { id: runId, text: r.diff });
      if (space === 'team') audit(add, key, runId, at(last), o.pr);
    }
    if (o.item) {
      add('workitem', {
        ...o.item,
        title: o.itemTitle,
        body: o.itemBody || '',
        state: o.itemState,
        thread: id,
        assignee: o.agent ? { kind: 'agent', agent: o.agent.id } : null,
        pr: o.pr || null,
        updated: at(last),
      });
    }
    return { id, run: runId };
  }

  const setupSteps = (ago) => [
    ['setup', 'Cloned the repository', `${projectRepo} at main`, ago],
    ['setup', 'Started the sandbox', 'host sandbox, 2 CPU', ago - 1000],
  ];
  // What a sandbox did before the agent began: [what, title, seconds, state,
  // output]. Without `ready`, it still starts.
  const start = (seq, ago, steps, ready = true) => {
    let t = at(ago);
    const list = steps.map(([what, title, seconds, state = 'done', detail = null]) => {
      const started = t;
      t += seconds * 1000;
      return { what, title, state, started, ended: state === 'running' ? null : t, detail };
    });
    return { at: seq, steps: list, ready: ready ? t : null };
  };
  const setUp = [
    ['create', 'Created the sandbox', 3],
    ['connect', 'Connected', 1],
    ['clone', `Cloned ${project.repo}`, 6],
    ['tools', 'Installed node 24', 22],
  ];
  const changes = {
    files: [
      { path: 'web/src/pages/Settings.tsx', additions: 42, deletions: 7 },
      { path: 'web/src/lib/theme.ts', additions: 18, deletions: 0 },
      { path: 'web/src/lib/theme.test.ts', additions: 31, deletions: 0 },
    ],
    additions: 91,
    deletions: 7,
  };
  const diff = [
    'diff --git a/web/src/lib/theme.ts b/web/src/lib/theme.ts',
    'new file mode 100644',
    '--- /dev/null',
    '+++ b/web/src/lib/theme.ts',
    '@@ -0,0 +1,6 @@',
    "+export type Theme = 'system' | 'light' | 'dark';",
    '+',
    '+export function applyTheme(t: Theme) {',
    "+  const dark = t === 'dark' || (t === 'system' && matchMedia('(prefers-color-scheme: dark)').matches);",
    "+  document.documentElement.dataset.theme = dark ? 'dark' : 'light';",
    '+}',
    'diff --git a/web/src/pages/Settings.tsx b/web/src/pages/Settings.tsx',
    '--- a/web/src/pages/Settings.tsx',
    '+++ b/web/src/pages/Settings.tsx',
    '@@ -12,7 +12,9 @@ export function Settings() {',
    '   return (',
    '     <Page title="Settings">',
    '-      <Section title="Account" />',
    '+      <Section title="Appearance">',
    '+        <ThemePicker />',
    '+      </Section>',
    '     </Page>',
    '   );',
    ' }',
    '',
  ].join('\n');

  // 1. A question waits for an answer (Needs you). A long history.
  const ask = thread('team', 'ask', {
    title: 'Move the session store to SQLite',
    worker: 'Rook',
    agent: rook,
    state: 'needs_you',
    item: linked.ask,
    itemTitle: 'Move the session store to SQLite',
    itemBody: 'Sessions live in memory and are lost on restart. Keep them in SQLite.',
    itemState: 'doing',
    messages: [
      ['me', 'Sessions are lost on every restart. Move the session store to SQLite, same file as the rest.', 3 * hour],
      ['agent', 'I read `session.rs` and `store.rs`. Sessions are a `HashMap` behind a lock. Plan:\n\n1. A `sessions` table with the token hash, person and expiry.\n2. Read through on each request, write on sign-in and sign-out.\n3. A migration that creates the table.\n\nI will start with the table and tests.', 3 * hour - 4 * min],
      ['me', 'Good. Keep the token hash, never the token.', 3 * hour - 6 * min],
      ['agent', 'Yes: only the SHA-256 of the token is stored. The table and the read path are done; 14 tests pass.', 2 * hour],
      ['Mira', 'Will existing sessions survive the deploy?', 90 * min],
      ['agent', 'Not as written: they are in memory, so everyone signs in again once. I can add a one-time copy at start if you want it.', 85 * min],
      ['me', 'Not needed, one sign-in is fine.', 80 * min],
      ['agent', 'Expired sessions: should I delete them on a timer, or when someone uses one?', 20 * min],
    ],
    run: {
      state: 'needs_input',
      started: 3 * hour - min,
      question: { text: 'Expired sessions: delete them on a timer, or when someone uses one?', options: ['On a timer (hourly)', 'When used', 'Both'] },
      plan: [
        { text: 'Add a sessions table and a migration', state: 'done' },
        { text: 'Read sessions from SQLite', state: 'done' },
        { text: 'Clean up expired sessions', state: 'doing' },
        { text: 'Open a PR', state: 'todo' },
      ],
      steps: [
        ...setupSteps(3 * hour - min),
        ['model', 'Read session.rs and store.rs', null, 3 * hour - 3 * min],
        ['tool', 'Ran cargo test -p store', '14 passed', 2 * hour],
        ['question', 'Asked about expired sessions', null, 20 * min],
      ],
      activity: 'Waiting for your answer',
    },
  });

  // 2. A plan in progress.
  thread('team', 'plan', {
    title: 'Add a dark mode toggle to settings',
    worker: 'Rook',
    agent: rook,
    state: 'running',
    item: linked.plan,
    itemTitle: 'Theme picker in Settings',
    itemBody: 'System, light or dark; stored per person.',
    itemState: 'doing',
    messages: [
      ['me', 'Add a theme picker to Settings: system, light, dark. Store it per person.', 40 * min],
      ['agent', 'Plan:\n\n- [x] Add `applyTheme` and a test\n- [ ] Add the picker to Settings\n- [ ] Store the choice with `PATCH /me`\n- [ ] Open a PR', 35 * min],
    ],
    run: {
      state: 'running',
      started: 39 * min,
      activity: 'Editing web/src/pages/Settings.tsx',
      plan: [
        { text: 'Add applyTheme and a test', state: 'done' },
        { text: 'Add the picker to Settings', state: 'doing' },
        { text: 'Store the choice with PATCH /me', state: 'todo' },
        { text: 'Open a PR', state: 'todo' },
      ],
      steps: [
        ['setup', 'Set up on ci-west-2', null, 39 * min],
        ['model', 'Planned the change', null, 35 * min],
        ['tool', 'Wrote web/src/lib/theme.ts', null, 20 * min],
        ['note', 'ci-west-2 went offline. mini-1 continues this run from step 3.', null, 15 * min],
        ['tool', 'Ran npm test', '3 passed', 12 * min],
      ],
      node: 'mini-1',
      start: start(1, 39 * min, [
        ...setUp,
        ['command', 'The setup command failed (exit code 1): npm run build:icons', 9, 'failed', 'npm error Missing script: "build:icons"'],
      ]),
      branch: 'rook/theme-picker',
      on_host: { commits: null, unpushed: true },
      changes,
      diff,
    },
  });

  // A sandbox that starts.
  thread('team', 'starting', {
    title: 'Explain how the sign-in works',
    worker: 'Rook',
    agent: rook,
    state: 'running',
    messages: [['me', 'Explain how the sign-in works, with the files.', min / 2 + 1000]],
    run: {
      state: 'running',
      started: min / 2,
      spent: 0,
      tokens: 0,
      node: 'mini-1',
      steps: [['setup', 'Set up on mini-1', null, min / 2]],
      start: start(1, min / 2, [...setUp.slice(0, 3), ['tools', 'Installing node 24', 0, 'running']], false),
    },
  });

  // 3. A failed run.
  thread('team', 'failed', {
    title: 'Upgrade the HTTP client to the next major version',
    worker: 'Wren',
    agent: wren,
    state: 'failed',
    item: linked.failed,
    itemTitle: 'Upgrade the HTTP client',
    itemState: 'doing',
    messages: [
      ['me', 'Upgrade the HTTP client to the next major version and fix what breaks.', 5 * hour],
      ['agent', 'Updated the version and fixed 6 call sites. The build fails in the TLS feature: the new version renamed it.', 4 * hour + 30 * min],
    ],
    run: {
      state: 'failed',
      started: 5 * hour - min,
      error: 'the sandbox ran out of memory and stopped',
      spent: 61,
      steps: [
        ['setup', 'Set up on ci-west-2', null, 5 * hour - min],
        ['tool', 'Ran cargo update -p http-client', null, 4 * hour + 50 * min],
        ['tool', 'Ran cargo build', 'error: feature `rustls` not found', 4 * hour + 35 * min],
        ['error', 'Failed, retrying once', 'the sandbox ran out of memory and stopped', 4 * hour + 28 * min],
        ['setup', 'Set up on mini-1', null, 4 * hour + 27 * min],
        ['tool', 'Edited src/client.rs', null, 4 * hour + 24 * min],
        ['error', 'Failed', 'the sandbox ran out of memory and stopped', 4 * hour + 20 * min],
      ],
      node: 'mini-1',
      start: start(5, 4 * hour + 27 * min, setUp),
      failure: { kind: 'memory', during: 'cargo build', had_gb: 4, more_gb: 8 },
      tries: [
        { node: 'ci-west-2', error: 'the sandbox ran out of memory and stopped', step: 3, at: at(4 * hour + 28 * min) },
        { node: 'mini-1', error: 'the sandbox ran out of memory and stopped', step: 7, at: at(4 * hour + 20 * min) },
      ],
      branch: 'wren/http-client',
      on_host: { commits: 2, unpushed: false },
    },
  });

  // 4. PR cards in each state.
  const done = (key, o) =>
    thread('team', key, {
      worker: o.agent.name,
      agent: o.agent,
      state: 'done',
      messages: o.messages,
      pr: o.pr,
      item: linked[key],
      itemTitle: o.title,
      itemState: o.itemState || 'review',
      title: o.title,
      run: {
        state: 'done',
        started: o.messages[0][2] - min,
        changes,
        diff,
        steps: [
          ...setupSteps(o.messages[0][2] - min),
          ['model', 'Made the change', null, o.messages[0][2] - 10 * min],
          ['push', `Pushed ${o.pr.branch}`, null, o.messages[0][2] - 20 * min],
          ['pr', `Opened PR #${o.pr.number}`, null, o.messages[0][2] - 21 * min],
          ...(o.extraSteps || []),
        ],
        fix_runs: o.fixRuns,
      },
    });
  done('pending', {
    agent: rook,
    title: 'Cache the project list on the client',
    pr: pr(9001, 'Cache the project list', 'ether/cache-projects', 'open', 'pending', 'none', {
      check_counts: { passed: 3, failed: 0, running: 2, total: 5 },
    }),
    messages: [
      ['me', 'The project list loads on every page. Cache it.', 2 * hour],
      ['agent', 'Opened PR #9001 (demo). Checks are running.', 90 * min],
    ],
  });
  done('cifail', {
    agent: wren,
    title: 'Run the web tests on Windows in CI',
    pr: pr(9002, 'Web tests on Windows', 'ether/ci-windows', 'open', 'failed', 'none', {
      failed_checks: ['web (windows-latest)', 'clippy'],
      check_counts: { passed: 6, failed: 2, running: 0, total: 8 },
      auto_fix: true,
    }),
    fixRuns: 3,
    messages: [
      ['me', 'Add Windows to the web test matrix.', 6 * hour],
      ['agent', 'Opened PR #9002 (demo).', 5 * hour],
      ['system', 'CI failed on PR #9002: web (windows-latest), clippy.', 4 * hour],
      ['agent', 'Fixed the path separator in two tests. Pushed again.', 3 * hour],
      ['system', 'CI failed on PR #9002: web (windows-latest).', 2 * hour],
    ],
    extraSteps: [['checks', 'Checks failed', 'web (windows-latest), clippy', 4 * hour]],
  });
  done('review', {
    agent: rook,
    title: 'Show the node name in the header',
    pr: pr(9003, 'Node name in the header', 'ether/header-node', 'open', 'passed', 'none', {
      ci_fixed: { at: at(day - 2 * hour), tries: 2 },
    }),
    messages: [
      ['me', 'Show which node serves the page, in the header.', day],
      ['agent', 'Done: PR #9003 (demo). Checks pass; it waits for a review.', day - hour],
    ],
  });
  done('approved', {
    agent: rook,
    title: 'Retry failed webhook deliveries',
    pr: pr(9004, 'Retry webhook deliveries', 'ether/webhook-retry', 'open', 'passed', 'approved'),
    messages: [
      ['Theo', 'Webhooks are dropped when the receiver is down. Retry them with backoff.', 2 * day],
      ['agent', 'Opened PR #9004 (demo): three tries, 1 s, 10 s, 60 s.', 2 * day - hour],
      ['Theo', 'Approved. Merge it when you are ready.', day + 2 * hour],
    ],
  });
  done('changes', {
    agent: wren,
    title: 'Explain the backup settings in the docs',
    pr: pr(9005, 'Backup settings docs', 'ether/docs-backup', 'open', 'passed', 'changes_requested', {
      review_comments: 2,
    }),
    messages: [
      ['me', 'The docs do not say what the backup settings do. Add a page.', 30 * hour],
      ['agent', 'Opened PR #9005 (demo).', 29 * hour],
      ['Mira', 'Two comments: name the defaults, and link the restore steps.', 7 * hour],
    ],
  });
  done('merged', {
    agent: rook,
    title: 'Fix the flaky clock test',
    itemState: 'done',
    pr: pr(9006, 'Fix the flaky clock test', 'ether/clock-test', 'merged', 'passed', 'approved', {
      // In this month on each day, for the count on the agent page.
      merged_at: Math.max(at(2 * day), Date.parse(`${new Date(now).toISOString().slice(0, 7)}-01T00:00:00Z`)),
    }),
    messages: [
      ['me', 'The clock test fails one time in twenty. Find out why.', 3 * day],
      ['agent', 'It read the real clock. It now uses the test clock: PR #9006 (demo).', 3 * day - hour],
      ['system', 'PR #9006 was merged.', 2 * day],
    ],
  });

  // 5. A member's thread, working.
  thread('team', 'mira', {
    title: 'Profile the board page on a slow phone',
    by: people.Mira.id,
    worker: 'Wren',
    agent: wren,
    state: 'running',
    item: linked.mira,
    itemTitle: 'Speed up the board page',
    itemState: 'doing',
    messages: [['Mira', 'The board page takes 3 s on a slow phone. Profile it and fix the worst part.', 25 * min]],
    run: { state: 'running', started: 24 * min, activity: 'Running the profiler', steps: setupSteps(24 * min) },
  });

  // 6. A short answered thread, no code, no work item.
  thread('team', 'short', {
    title: 'Which Node version does CI use?',
    worker: 'Rook',
    agent: rook,
    state: 'idle',
    messages: [
      ['me', 'Which Node version does CI use?', 50 * hour],
      ['agent', 'Node 22, from `.github/workflows/ci.yml` (setup-node, `node-version: 22`).', 50 * hour - 2 * min],
    ],
    run: { state: 'done', started: 50 * hour, steps: [['model', 'Read ci.yml', null, 50 * hour - min]], spent: 2, tokens: 3100 },
  });

  // 6b. Files that the agent saved: an image, a page with two versions, a table.
  const files = thread('team', 'files', {
    title: 'Report on the build times',
    worker: 'Wren',
    agent: wren,
    state: 'done',
    messages: [
      ['me', 'How long do the builds take? Make a page that I can show, with the numbers.', 50 * min],
      ['agent', 'I measured the last 30 builds. The page has a chart and the slowest steps.', 40 * min],
      ['me', 'Good. Put the median in the title.', 30 * min],
      ['agent', 'Done: the page says it now. The numbers are in `build-times.csv`.', 20 * min],
    ],
    run: {
      state: 'done',
      started: 49 * min,
      spent: 12,
      steps: [
        ...setupSteps(49 * min),
        ['tool', 'Ran node measure.mjs', '30 builds', 45 * min],
        ['tool', 'Edited report.html', null, 25 * min],
      ],
    },
  });
  const minutes = [9, 11, 10, 14, 12, 9, 8, 13, 10, 7, 8, 6];
  const report = (title, note) => `<!doctype html>
<html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width">
<title>${title}</title>
<style>body{font:16px/1.5 system-ui,sans-serif;margin:32px auto;max-width:640px;padding:0 16px;color:#1c2333}
h1{font-size:24px}.b{display:flex;gap:6px;align-items:flex-end;height:180px}.b i{flex:1;background:#3d5cc2;border-radius:4px 4px 0 0}
button{font:inherit;padding:6px 14px}</style>
<h1>${title}</h1><p>${note}</p>
<div class="b">${minutes.map((m) => `<i style="height:${m * 12}px" title="${m} min"></i>`).join('')}</div>
<p><button id="s">Sort the bars</button></p>
<script>document.getElementById('s').onclick=()=>{const b=document.querySelector('.b');[...b.children].sort((x,y)=>y.offsetHeight-x.offsetHeight).forEach((i)=>b.append(i))}</script></html>
`;
  const bars = (x, y) => {
    const bar = Math.floor((x - 20) / 50);
    const inBar = bar >= 0 && bar < minutes.length && (x - 20) % 50 < 38 && y > 300 - minutes[bar] * 18 && y < 300;
    return inBar ? [61, 92, 194] : y === 300 ? [120, 126, 140] : [244, 245, 247];
  };
  const saved = (key, name, version, ago, content) =>
    team('savedfile', {
      id: sid(`file-${key}-${version}`),
      thread: files.id,
      run: files.run,
      worker: 'Wren',
      name,
      version,
      created: at(ago),
      content: Buffer.from(content).toString('base64'),
    });
  saved('chart', 'build-times.png', 1, 43 * min, png(640, 320, bars));
  saved('page', 'report.html', 1, 42 * min, report('Build times', 'The last 12 builds, in minutes.'));
  saved('page', 'report.html', 2, 24 * min, report('Build times: 9.5 minutes in the median', 'The last 12 builds, in minutes. The slowest step is the tests.'));
  saved('table', 'build-times.csv', 1, 23 * min, ['build,minutes', ...minutes.map((m, i) => `${i + 1},${m}`), ''].join('\n'));

  // 7. An answered question.
  thread('team', 'answered', {
    title: 'Pick a license header for new files',
    worker: 'Wren',
    agent: wren,
    state: 'idle',
    messages: [
      ['me', 'Add a license header to new source files.', 20 * hour],
      ['agent', 'Which form: the full notice, or one SPDX line?', 19 * hour],
      ['me', 'One SPDX line', 18 * hour],
      ['agent', 'Done: one SPDX line in 41 files; a check in CI keeps it.', 17 * hour],
    ],
    run: {
      state: 'done',
      started: 20 * hour,
      steps: [
        ['question', 'Asked about the header form', null, 19 * hour],
        ['answer', 'One SPDX line', null, 18 * hour],
        ['model', 'Added the header', null, 17 * hour],
      ],
    },
  });

  // ---- Inbox (one of each kind) ----
  const inbox = (key, o) =>
    team('inbox', {
      id: sid(`inbox-${key}`),
      space: '',
      project: project.id,
      thread: null,
      run: null,
      agent: null,
      person: null,
      body: '',
      options: [],
      answer: null,
      resolved: null,
      snoozed_until: null,
      ...o,
    });
  inbox('question', {
    kind: 'question',
    thread: ask.id,
    run: ask.run,
    agent: rook.id,
    title: 'Rook asks: expired sessions',
    body: 'Delete them on a timer, or when someone uses one?',
    options: ['On a timer (hourly)', 'When used', 'Both'],
    created: at(20 * min),
  });
  inbox('review', {
    kind: 'review',
    thread: sid('th-review'),
    run: sid('run-review'),
    agent: rook.id,
    title: 'PR #9003 (demo) is ready for review',
    body: 'Node name in the header. Checks pass.',
    options: ['Open PR'],
    created: at(day - hour),
  });
  inbox('failed', {
    kind: 'failed',
    thread: sid('th-failed'),
    run: sid('run-failed'),
    agent: wren.id,
    title: 'Wren stopped: Upgrade the HTTP client',
    body: 'The sandbox ran out of memory during `cargo build` (4 GB limit).',
    options: ['Retry with 8 GB', 'Retry', 'Dismiss'],
    created: at(4 * hour + 20 * min),
  });
  inbox('budget', {
    kind: 'budget',
    agent: wren.id,
    project: null,
    title: 'Wren used 82% of its budget',
    body: '$4.10 of $5.00 this month.',
    options: ['Raise the budget', 'Dismiss'],
    created: at(3 * hour),
  });
  inbox('paused', {
    kind: 'paused',
    title: 'While Ether was paused',
    body: 'Schedule "Nightly dependency check" ran late: 1 run for 2 missed times.',
    created: at(9 * hour),
  });
  inbox('certificate', {
    kind: 'certificate',
    project: null,
    title: 'A node certificate expires in 6 days',
    body: 'Renew it on the owner machine with `ether owner sign`.',
    created: at(26 * hour),
  });
  // Problems that Ether finds itself: each goes to who can correct it.
  const problem = (key, cause, subject, ago, o) =>
    inbox(key, { project: null, person: me.id, about: { cause, subject }, created: at(ago), ...o });
  problem('git', 'git_connection', 'seed-git', 50 * min, {
    kind: 'problem',
    title: 'GitHub refused the shared connection',
    body: 'The connection demo-team expired or was removed on GitHub. Threads and changes are safe. Agents cannot read or push until you connect it again.',
  });
  problem('model', 'model_sign_in', 'seed-model', 2 * hour, {
    kind: 'problem',
    title: 'Demo model refused its shared key',
    body: "The model's service no longer takes the key or the identity of Ether. Threads are safe. Agents that use this model fail until you correct it.",
  });
  problem('stopped', 'agent_stopped', wren.id, 5 * hour, {
    kind: 'problem',
    agent: wren.id,
    title: 'Wren is stopped',
    body: 'It starts no work, and its runs stopped. Its threads and changes are safe. It works again when you resume it.',
  });
  problem('spent', 'budget_used', rook.id, 6 * hour, {
    kind: 'budget',
    agent: rook.id,
    title: 'Rook used its budget and stopped',
    body: 'It used $20.00 of $20.00 this month. Its threads and changes are safe. It starts again when you raise the budget.',
  });
  inbox('done', {
    kind: 'question',
    thread: sid('th-answered'),
    run: sid('run-answered'),
    agent: wren.id,
    title: 'Wren asked: license header form',
    body: 'The full notice, or one SPDX line?',
    options: ['Full notice', 'One SPDX line'],
    answer: 'One SPDX line',
    resolved: at(18 * hour),
    created: at(19 * hour),
  });

  // Wren spent most of its budget.
  team('agent', { ...wren, projects: [project.id], spent_cents: 410, warned: wren.month });

  // ---- Automations (display only: seeded ones never fire) ----
  team('schedule', {
    id: sid('schedule-nightly'),
    space: '',
    project: project.id,
    name: 'Nightly dependency check',
    task: 'Check for outdated dependencies and open one PR with safe updates.',
    every_ms: day,
    next: now + 7 * hour,
    missed: { kind: 'run_once' },
    created_by: me.id,
    last_run: at(17 * hour),
    created: at(10 * day),
  });
  team('trigger', {
    id: sid('trigger-issue'),
    space: '',
    project: project.id,
    name: 'Triage new issues',
    on: 'issue',
    task: 'Label the issue and say whether it is a bug, a question or a feature.',
    late: { kind: 'deliver_late' },
    created_by: me.id,
    created: at(8 * day),
  });

  // ---- Personal Assistant threads (the owner's space) ----
  thread('me', 'p-long', {
    title: 'Plan the move to a new laptop',
    worker: 'Assistant',
    state: 'idle',
    phone: true,
    messages: [
      ['me', 'I get a new laptop next week. What should I move, and in what order?', 2 * day],
      ['agent', 'Start with what you cannot rebuild: SSH and signing keys, password manager export, local-only repos and stashes. Then dotfiles, then tools.', 2 * day - min],
      ['me', 'Which repos have local-only work?', 2 * day - 5 * min],
      ['agent', 'Run `git status` and `git stash list` in each, and `git log @{u}..` for unpushed commits. Want a script for that?', 2 * day - 6 * min],
      ['me', 'Yes, a small one.', 2 * day - 10 * min],
      ['agent', '```sh\nfor d in ~/repos/*/; do\n  (cd "$d" && echo "== $d" && git status -s && git stash list && git log --oneline @{u}.. 2>/dev/null)\ndone\n```', 2 * day - 11 * min],
      ['me', 'Thanks, that found two.', 2 * day - hour],
    ],
    run: { state: 'done', started: 2 * day, spent: 4, tokens: 6200, steps: [] },
  });
  // Cards of the Assistant, one in each state. Approve on the first one does
  // the real thing: it adds a comment.
  const card = (key, title, lines, action, state, ago, o = {}) =>
    mine('toolcard', {
      id: sid(`card-${key}-${now}`),
      space: '',
      thread: sid('th-p-long'),
      run: null,
      person: me.id,
      tool: `ether_${action.do}`,
      tool_version: 1,
      title,
      lines: lines.map(([label, text]) => ({ label, text })),
      action,
      state,
      created: at(ago),
      ...o,
    });
  const brief = 'Add a retry to the import job.\n\nThe job stops at the first timeout of the source. Try 3 times with a growing pause, and write each try to the log.\n\nDone when a test shows an import that works on the second try.';
  card('comment', `Comment on ${linked.review.key}`, [['Work item', `${linked.review.key} in ${project.name}`], ['Text', 'The header must also show the version of the node.'], ['Who can read it', 'Ana, Mira']], { do: 'work_comment', item: linked.review.id, text: 'The header must also show the version of the node.' }, 'waiting', 3 * min);
  card('hand', `Start a thread with Rook in ${project.name}`, [['Project', project.name], ['Agent', 'Rook'], ['Text', brief], ['Who can read it', 'Ana, Mira']], { do: 'handover', project: project.id, agent: rook.id, brief }, 'waiting', 5 * min);
  card('failed', `Start a thread with Wren in ${project.name}`, [['Project', project.name], ['Agent', 'Wren'], ['Text', 'Update the import guide.']], { do: 'handover', project: project.id, agent: wren.id, brief: 'Update the import guide.' }, 'failed', 40 * min, { decided: at(39 * min), result: 'the agent Wren is stopped' });
  card('no', 'Archive the project Old site', [['Project', 'Old site']], { do: 'project_archive', project: 'seed-gone' }, 'declined', 50 * min, { decided: at(49 * min) });
  card('yes', `Make a work item in ${project.name}`, [['Project', project.name], ['Title', linked.review.title]], { do: 'work_create', project: project.id, title: linked.review.title, body: '' }, 'approved', hour, { decided: at(59 * min), result: `Made work item ${linked.review.key}`, link: `/work/${linked.review.id}` });

  // Comments on a work item, and calls of the Ether tools for the audit.
  const comment = (key, author, who, body, ago) =>
    team('workcomment', { id: sid(`comment-${key}`), item: linked.review.id, project: project.id, author, author_id: who.id, author_name: who.name, body, created: at(ago) });
  comment('a', 'person', people.Mira || me, 'Can it also show how long the node runs?', 3 * hour);
  comment('b', 'agent', rook, 'The uptime is in the tooltip. I kept the header short because the phone has **no room** for it.', 2 * hour);
  const tool = (key, name, result, ago, reason = null) =>
    team('toolcall', { id: sid(`tool-${key}`), run: sid('run-review'), thread: sid('th-review'), worker: 'Rook', agent: rook.id, tool: name, version: 1, input_sha256: '0'.repeat(64), result, reason, ms: 12, created: at(ago) });
  tool('a', 'ether_work_get', 'ok', 8 * min);
  tool('b', 'ether_project_create', 'refused', 9 * min, 'an agent works only in its project');

  thread('me', 'p-short', {
    title: 'Regex for a semver tag',
    worker: 'Assistant',
    state: 'idle',
    messages: [
      ['me', 'A regex for a tag like v1.2.3?', 6 * hour],
      ['agent', '`^v\\d+\\.\\d+\\.\\d+$`', 6 * hour - min],
    ],
    run: { state: 'done', started: 6 * hour, spent: 1, tokens: 900, steps: [] },
  });
  thread('me', 'p-ask', {
    title: 'Tidy the README of my dotfiles',
    worker: 'Assistant',
    state: 'needs_you',
    repo: projectRepo,
    messages: [
      ['me', 'Tidy the README: shorter, with an install section.', 15 * min],
      ['agent', 'Should the install section use the script or manual steps?', 10 * min],
    ],
    run: {
      state: 'needs_input',
      started: 15 * min,
      question: { text: 'Should the install section use the script or manual steps?', options: ['The script', 'Manual steps'] },
      steps: [['question', 'Asked about the install section', null, 10 * min]],
    },
  });

  const r = await seed({ put });
  console.log(`Seeded project "${projectName}" (${projectRepo}): ${r.written} objects, ${marks.length} marked.`);
  console.log(`Open ${base}/projects/${project.id}/work`);
}

main().catch((e) => {
  console.error(e.message || e);
  process.exit(1);
});
