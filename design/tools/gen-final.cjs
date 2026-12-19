// Final draft (round 3): the calm rules on the round 2 frame. Usage: node gen-final.cjs <blobUrl>
const fs = require('fs');
const path = require('path');
const P = path.join(__dirname, 'project');
// Git Bash turns a "/_blob/..." argument into a Windows path, so keep only the /_blob/<id> part.
const css = (process.argv[2] || fs.readFileSync(path.join(P, 'Main.dc.html'), 'utf8')).match(/\/_blob\/[0-9a-f]+/)[0];
const qr = fs.readFileSync(path.join(__dirname, 'qr.svg.txt'), 'utf8');

const sv = (d, s = 24, w = 1.75) => `<svg width="${s}" height="${s}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="${w}" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${d}</svg>`;
const I = {
  home: '<path d="M4 10.5 12 4l8 6.5V20h-5.5v-6h-5v6H4z"/>',
  threads: '<path d="M4 5.5h16v10H9l-5 4z"/>',
  inbox: '<path d="M3 13h5l1.5 2.5h5L16 13h5"/><path d="M5.5 5h13L21 13v6H3v-6z"/>',
  work: '<rect x="3.5" y="4" width="7" height="16" rx="1.5"/><rect x="13.5" y="4" width="7" height="10" rx="1.5"/>',
  plus: '<path d="M12 5v14M5 12h14"/>',
  search: '<circle cx="11" cy="11" r="6.5"/><path d="m16 16 4.5 4.5"/>',
  back: '<path d="M15 5 8 12l7 7"/>',
  chev: '<path d="m9.5 6 6 6-6 6"/>',
  down: '<path d="m7 10 5 5 5-5"/>',
  x: '<path d="M6 6l12 12M18 6 6 18"/>',
  dots: '<circle cx="5.5" cy="12" r="1.4" fill="currentColor" stroke="none"/><circle cx="12" cy="12" r="1.4" fill="currentColor" stroke="none"/><circle cx="18.5" cy="12" r="1.4" fill="currentColor" stroke="none"/>',
  mic: '<rect x="9" y="3.5" width="6" height="11" rx="3"/><path d="M5.5 11.5a6.5 6.5 0 0 0 13 0M12 18v2.5"/>',
  send: '<path d="M12 19V5M6 11l6-6 6 6"/>',
  files: '<path d="M7 3.5h7l4 4V20.5H7z"/><path d="M14 3.5v4h4M10 12h5M10 15.5h5"/>',
  ext: '<path d="M14 4h6v6M20 4l-9 9M18 14v5H5V6h5"/>',
  agent: '<rect x="4" y="7" width="16" height="12" rx="3"/><path d="M12 7V4M9 13h.01M15 13h.01"/>',
  node: '<rect x="3.5" y="5" width="17" height="11" rx="2"/><path d="M8 20h8M12 16v4"/>',
  gear: '<circle cx="12" cy="12" r="3"/><path d="M12 3v2.5M12 18.5V21M3 12h2.5M18.5 12H21M5.6 5.6l1.8 1.8M16.6 16.6l1.8 1.8M5.6 18.4l1.8-1.8M16.6 7.4l1.8-1.8"/>',
  spend: '<path d="M4 18h16M7 15V9M12 15V6M17 15v-4"/>',
  check: '<path d="m5 12.5 4.5 4.5L19 7.5"/>',
  info: '<circle cx="12" cy="12" r="8.5"/><path d="M12 11v5M12 8h.01"/>',
  ask: '<path d="M12 3.5 13.8 9l5.7 1.2-5.7 1.6L12 17.5l-1.8-5.7L4.5 10.2 10.2 9z"/>',
  snooze: '<circle cx="12" cy="13" r="7"/><path d="M12 9.5V13l2.5 1.5M5 4.5 3 6.5M19 4.5l2 2"/>',
  filter: '<path d="M4 6h16M7 12h10M10 18h4"/>',
  panel: '<rect x="3.5" y="4.5" width="17" height="15" rx="2"/><path d="M15 4.5v15"/>',
};
const W = 'var(--warn)', D = 'var(--danger)', OK = 'var(--ok)', V = 'var(--violet)', INFO = 'var(--info)';

const page = (title, body, w, h, root) => `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>${title}</title>
<script src="./support.js"></script>
<link rel="stylesheet" href="${css}">
</head>
<body>
<x-dc>
<helmet>
<link href="https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600;700&amp;family=JetBrains+Mono&amp;display=swap" rel="stylesheet">
<style>body{margin:0}</style>
</helmet>
<div class="o ${root} t-{{theme}}">
${body}
</div>
</x-dc>
<script type="text/x-dc" data-dc-script data-props='{"theme":{"editor":"enum","options":["dark","light"],"default":"dark"},"$preview":{"width":${w},"height":${h}}}'>
class Component extends DCLogic {
renderVals() {
return { theme: this.props.theme ?? 'dark' };
}
}
</script>
</body>
</html>
`;
const out = {};

// ───────────── Desktop parts ─────────────
const live = '<span class="f-live"></span>';
const dotS = (c) => `<span style="width: 8px; height: 8px; border-radius: 4px; background: ${c}; flex: none; display: inline-block"></span>`;
const side = (on, proj) => {
  const nav = (ic, t, h, n, warn) => `<a class="f-nav${on === t ? ' on' : ''}" href="${h}.dc.html">${sv(ic, 18, 1.7)}<span>${t}</span>${n ? `<span class="n${warn ? ' w' : ''}">${n}</span>` : ''}</a>`;
  const projs = [['S', "Sam's space"], ['B', 'Billing'], ['M', 'Mobile app'], ['D', 'Docs site']];
  return `<aside class="f-side">
<div class="f-brand"><span class="f-mark">e</span><span style="flex: 1">Ether</span><span style="color: var(--faint); display: inline-flex">${sv(I.search, 18)}</span></div>
<a class="f-new" href="Start.dc.html">${sv(I.plus, 18, 1.8)}<span style="flex: 1">New thread</span><span class="f-kbd">N</span></a>
${nav(I.threads, 'Threads', 'Start')}
${nav(I.inbox, 'Inbox', 'Inbox', '3')}
${nav(I.work, 'Work', 'Project')}
<p class="f-label">Projects</p>
${projs.map(([l, n]) => `<a class="f-proj${proj === n ? ' on' : ''}" href="Project.dc.html"><span class="l">${l}</span>${n}</a>`).join('\n')}
<span style="flex: 1"></span>
${nav(I.agent, 'Agents', 'Agent', '2 running')}
${nav(I.node, 'Nodes', 'Nodes', '3 online')}
<div style="display: flex; align-items: center; gap: 10px; padding: 10px 6px 0; margin-top: 8px; border-top: 1px solid var(--border); font-size: 14px"><span class="f-av" style="width: 26px; height: 26px; border-radius: 13px; font-size: 11px">SI</span><span style="flex: 1">Sam Ito</span><span style="color: var(--faint); display: inline-flex">${sv(I.gear, 16)}</span></div>
</aside>`;
};
const desk = (title, on, proj, panel) => page(title, `${side(on, proj)}\n<div class="f-panel">\n${panel}\n</div>`, 1440, 900, 'f-desk');
const fRow = (t, d, w, o = {}) => `<${o.href ? `a href="${o.href}"` : 'div'} class="f-row${o.on ? ' on' : ''}"${o.style ? ` style="${o.style}"` : ''}>${o.dot ? `<span class="dot" style="background: ${o.dot}"></span>` : ''}${o.lead || ''}<span class="tx"><span class="t${o.dot ? ' b' : ''}">${t}</span><span class="d">${d}</span></span>${o.right || ''}${w ? `<span class="w">${w}</span>` : ''}</${o.href ? 'a' : 'div'}>`;
const head = (inner) => `<div class="f-head">${inner}</div>`;
const projHead = (tab) => head(`<span class="f-proj" style="padding: 0; gap: 8px; color: var(--foreground); font-weight: 600; font-size: 15px"><span class="l">B</span>Billing</span>
<nav class="f-utabs">${['Overview', 'Threads', 'Work', 'Agents', 'Settings'].map(t => `<a class="${t === tab ? 'on' : ''}" href="#">${t}</a>`).join('')}</nav>
<span class="grow"></span>
<button class="f-btn">${sv(I.ask, 16)}Ask the project</button>
<button class="f-btn pri">${sv(I.plus, 16, 2)}New item</button>`);
const composer = (ph, opts) => `<div class="f-composer"><span class="ph">${ph}</span><span class="bar">${opts}<span style="flex: 1"></span><span class="f-ib" style="width: 30px; height: 30px">${sv(I.mic, 18)}</span><span style="width: 30px; height: 30px; border-radius: 15px; background: var(--foreground); color: var(--background); display: inline-flex; align-items: center; justify-content: center">${sv(I.send, 16, 2.2)}</span></span></div>`;
const av = (l, ag, extra = '') => `<span class="f-av${ag ? ' ag' : ''}"${extra}>${l}</span>`;

// 1 · Start (Threads home): one composer, one line for the Inbox, running and recent threads.
out.Start = desk('Start, desktop', 'Threads', '', `<div class="f-col" style="align-items: center; overflow: hidden">
<div style="width: 720px; padding-top: 88px; display: flex; flex-direction: column">
<p style="font-size: 28px; line-height: 34px; font-weight: 700; letter-spacing: -0.02em; text-align: center; padding-bottom: 24px">What should we work on?</p>
${composer('Describe a task or ask a question', `<span class="f-pill soft"><span class="f-proj" style="all: unset; display: inline-flex"><span class="l" style="width: 16px; height: 16px; border-radius: 4px; font-size: 9px; background: var(--background); display: inline-flex; align-items: center; justify-content: center">B</span></span>Billing${sv(I.down, 14)}</span><span class="f-pill soft">${av('R', 1, ' style="width: 16px; height: 16px; font-size: 8px; border-radius: 4px"')}Rook${sv(I.down, 14)}</span><span style="color: var(--faint); padding-left: 6px">Sonnet 5.5</span>`)}
<a href="Inbox.dc.html" style="margin-top: 28px; display: flex; align-items: center; gap: 12px; padding: 12px 16px; border-radius: 10px; background: var(--warn-bg); color: var(--foreground); font-size: 14px">${dotS(W)}<b style="font-weight: 600">3 need you</b><span style="color: var(--muted-foreground); flex: 1">Keep the old PDF route? and 2 more</span><span style="color: var(--muted-foreground); display: inline-flex; align-items: center; gap: 4px">Inbox${sv(I.chev, 16)}</span></a>
<p class="f-h" style="padding: 26px 16px 4px">Running</p>
${fRow('Retry failed payouts', `${live}Rook · Billing · step 6 of ~9`, '13m', { href: 'Thread.dc.html', style: 'margin: 0' })}
${fRow('Bump React Native to 0.82', `${live}Nightly deps · Mobile app · CI 3 of 5`, '40m', { href: 'Thread.dc.html', style: 'margin: 0' })}
<p class="f-h" style="padding: 22px 16px 4px">Recent</p>
${fRow('Why do payouts fail on Mondays?', 'You and Assistant · Sam\'s space', '2h', { href: 'Thread.dc.html', style: 'margin: 0' })}
${fRow('Docs site nav cleanup', 'Quill opened PR #41', 'Yesterday', { href: 'Thread.dc.html', style: 'margin: 0' })}
${fRow('November spend report', 'You and Assistant', 'Mon', { href: 'Thread.dc.html', style: 'margin: 0' })}
<a href="#" style="padding: 12px 16px; font-size: 13px; color: var(--muted-foreground)">All threads</a>
</div>
</div>`);

// 2 · Inbox: plain rows, one decision in the reading pane.
out.Inbox = desk('Inbox, desktop', 'Inbox', '', `<section class="f-list">
<p class="f-ptitle">Inbox</p>
<p class="f-psub">3 need you</p>
${fRow('Keep the old PDF route?', 'Rook · Billing', '4m', { dot: W, on: 1 })}
${fRow('Review PR #218', 'Rook · Billing · CI passed', '22m', { dot: W, href: 'WorkItem.dc.html' })}
${fRow('Nightly deps is at 80% of budget', 'Mobile app · $32 of $40', '1h', { dot: W, href: 'Agent.dc.html' })}
<p class="f-h">Updates</p>
${fRow('CI fixed on PR #96', 'Nightly deps · 2 tries', '2h')}
${fRow('Quill opened PR #41', 'Docs site', '5h')}
${fRow('Rook finished run 41', 'Billing · $1.97', 'Yesterday')}
<a href="#" style="padding: 12px 24px; font-size: 13px; color: var(--muted-foreground)">9 more updates</a>
</section>
<main class="f-col">
${head(`<span class="st">${av('R', 1)}Rook asks · Billing · BIL-212</span><span class="grow"></span><button class="f-btn">${sv(I.snooze, 16)}Snooze</button><a class="f-btn" href="Thread.dc.html">Open the thread</a><button class="f-ib" aria-label="More">${sv(I.dots, 18)}</button>`)}
<div style="max-width: 680px; padding: 48px 56px 0; display: flex; flex-direction: column; gap: 16px">
<p style="font-size: 13px; color: var(--faint)">4 min ago · Retry failed payouts</p>
<p style="font-size: 26px; line-height: 32px; font-weight: 700; letter-spacing: -0.01em">Keep the old PDF route?</p>
<p style="font-size: 16px; line-height: 25px; color: var(--muted-foreground)">The old route <span class="mono" style="font-size: 14px">/invoices/:id/pdf</span> still gets 40 calls a day from the partner portal. I can keep it as a redirect to the new route, or remove it in this PR.</p>
<div style="display: flex; gap: 10px; padding-top: 6px"><button class="f-btn pri lg">Keep as redirect</button><button class="f-btn lg">Remove it</button></div>
<div style="height: 42px; border-radius: 8px; border: 1px solid var(--input); background: var(--field); display: flex; align-items: center; padding: 0 14px; font-size: 14px; color: var(--faint)">Or write an answer</div>
<p style="font-size: 13px; line-height: 20px; color: var(--faint); padding-top: 14px">Rook waits up to 24 h, then pauses and keeps its work.<br>Run 41 · step 6 of ~9 · $1.84 so far</p>
</div>
</main>`);

// 3 · Thread: the conversation and the plan. Changes and details on demand.
const plan = (items) => `<div style="display: flex; flex-direction: column; gap: 2px">${items.map(([s, t]) => `<div style="display: flex; align-items: center; gap: 12px; min-height: 30px; font-size: 15px${s === 'o' ? '; color: var(--muted-foreground)' : ''}">${s === 'd' ? `<span style="width: 18px; height: 18px; border-radius: 9px; background: var(--ok-bg); color: var(--ok); display: inline-flex; align-items: center; justify-content: center; flex: none">${sv(I.check, 12, 2.6)}</span>` : s === 'l' ? `<span style="width: 18px; height: 18px; display: inline-flex; align-items: center; justify-content: center; flex: none">${live}</span>` : '<span style="width: 18px; height: 18px; border-radius: 9px; border: 1.5px solid var(--input); flex: none"></span>'}<span${s === 'd' ? ' style="color: var(--muted-foreground)"' : ''}>${t}</span></div>`).join('')}</div>`;
const PLAN = [['d', 'Add a retry queue to <span class="mono" style="font-size: 13px">payouts/worker.ts</span>, 3 tries with back-off'], ['d', 'Move the PDF to <span class="mono" style="font-size: 13px">/v2/invoices/:id.pdf</span>'], ['l', 'Keep the old route as a redirect'], ['o', 'Update the tests, push and open a PR']];
const threadHead = (changesOn) => head(`<span class="crumb">Billing&nbsp;&nbsp;/&nbsp;&nbsp;Threads&nbsp;&nbsp;/</span><b>Retry failed payouts</b><span class="st" style="padding-left: 6px">${live}Rook is working · 13m</span><span class="grow"></span>
<span class="f-seg"><button class="on">Compact</button><button>Detailed</button></span>
<a class="f-btn${changesOn ? ' on' : ''}" href="${changesOn ? 'Thread' : 'ThreadDiff'}.dc.html">${sv(I.files, 16)}Changes <span style="color: var(--muted-foreground)">6</span></a>
<button class="f-btn danger">Stop</button><button class="f-ib" aria-label="Details">${sv(I.panel, 18)}</button>`);
const convo = (w) => `<div style="flex: 1; min-height: 0; overflow: hidden; display: flex; flex-direction: column; justify-content: flex-end; align-items: center; padding: 0 32px">
<div style="width: 100%; max-width: ${w}px; display: flex; flex-direction: column; gap: 20px; font-size: 15px; line-height: 24px; padding-bottom: 20px">
<a href="#" class="f-fold q">${sv(I.check, 14, 2)}Set up on ci-west-2 · 6 steps${sv(I.chev, 14)}</a>
<div style="align-self: flex-end; max-width: 520px; border-radius: 16px 16px 4px 16px; background: var(--segment-on); padding: 10px 14px">Failed payouts should retry three times with back-off. Also move the invoice PDF to the new route. Work item BIL-212.</div>
<p>I will add a retry queue to the payouts worker, move the PDF to the v2 route and update the tests. Then I open a PR.</p>
${plan(PLAN)}
<a href="ThreadDiff.dc.html" class="f-fold">${sv(I.files, 16)}Edited 6 files · 212 tests passed${sv(I.chev, 14)}</a>
<p style="color: var(--muted-foreground); font-size: 14px">Rook asked to keep <span class="mono" style="font-size: 13px">/invoices/:id/pdf</span>. You answered from the phone: <span style="color: var(--foreground)">Keep as redirect.</span></p>
<p style="display: flex; align-items: center; gap: 12px; color: var(--muted-foreground); font-size: 14px">${live}Adding the 301 redirect in <span class="mono" style="font-size: 13px">routes/invoices.ts</span></p>
</div>
<div style="width: 100%; max-width: ${w}px; padding-bottom: 20px">${composer('Steer Rook', '<span style="color: var(--faint)">Sonnet 5.5 · medium</span><span style="color: var(--faint); padding-left: 12px"><span class="f-kbd">Enter</span> steers now</span>')}</div>
</div>`;
out.Thread = desk('Thread, desktop', 'Threads', 'Billing', `<main class="f-col">
${threadHead(0)}
${convo(720)}
</main>`);

// 3 · Thread with the changes open: a split in the same panel.
const dl = (c, n, m, t) => `<div class="dl${c ? ' ' + c : ''}"><span class="ln">${n}</span><span class="mk">${m}</span><span style="flex: 1">${t}</span></div>`;
const files = [['payouts/worker.ts', 96, 12], ['payouts/retry-queue.ts', 58, 0], ['routes/invoices.ts', 4, 1, 1], ['invoices/pdf.ts', 11, 22], ['test/payouts.test.ts', 15, 4, 0, 1], ['test/invoices.test.ts', 3, 0, 0, 1]];
out.ThreadDiff = desk('Thread with changes, desktop', 'Threads', 'Billing', `<main class="f-col">
${threadHead(1)}
<div style="flex: 1; min-height: 0; display: flex">
<div class="f-col">${convo(560)}</div>
<section style="width: 600px; flex: none; border-left: 1px solid var(--border); display: flex; flex-direction: column; min-height: 0">
<div style="height: 48px; flex: none; display: flex; align-items: center; gap: 10px; padding: 0 12px 0 20px; border-bottom: 1px solid var(--border)"><b style="font-size: 14px; font-weight: 600">6 files</b><span style="font-size: 13px; color: var(--ok)">+184</span><span style="font-size: 13px; color: var(--danger)">−39</span><span class="grow" style="flex: 1"></span><span class="f-seg"><button class="on">Diff</button><button>Terminal</button><button>Preview</button></span><a class="f-ib" href="Thread.dc.html" aria-label="Close">${sv(I.x, 18)}</a></div>
<div style="padding: 8px 8px; flex: none">${files.map(([f, a, d, on, t]) => `<div style="display: flex; align-items: center; gap: 10px; height: 32px; padding: 0 12px; border-radius: 6px; font-size: 13px${on ? '; background: var(--selection)' : ''}${t ? '; color: var(--muted-foreground)' : ''}"><span class="mono" style="flex: 1; font-size: 12.5px">${f}</span><span style="color: var(--ok); font-size: 12px">+${a}</span><span style="color: var(--danger); font-size: 12px; width: 28px">${d ? '−' + d : ''}</span></div>`).join('')}</div>
<p style="padding: 10px 20px 8px; font-size: 12px; color: var(--faint); border-top: 1px solid var(--border)" class="mono">routes/invoices.ts</p>
<div class="code diff" style="border: 0; border-radius: 0; margin: 0 8px; font-size: 12.5px; line-height: 21px; white-space: pre-wrap; --ln: 36px">${dl('', 12, '', "router.get('/v2/invoices/:id.pdf', renderPdf)")}${dl('', 13, '', '')}${dl('a', 14, '+', '// Partner portal still calls the old route')}${dl('a', 15, '+', "router.get('/invoices/:id/pdf', (req, res) =&gt;")}${dl('a', 16, '+', "  res.redirect(301, `/v2/invoices/${req.params.id}.pdf`))")}${dl('', 17, '', '')}${dl('d', 18, '−', "router.get('/invoices/:id/pdf', renderPdfLegacy)")}${dl('', 19, '', 'export default router')}</div>
<span style="flex: 1"></span>
<div style="flex: none; display: flex; align-items: center; gap: 10px; padding: 10px 12px 10px 20px; border-top: 1px solid var(--border); font-size: 12px; color: var(--faint)"><span style="flex: 1">Branch rook/bil-212 · not pushed yet</span><button class="f-btn">Comment on a line</button></div>
</section>
</div>
</main>`);

// 4 · Work item: the board with a peek. Cards have a title and one line; the peek has one decision.
const card = (id, t, m, a, o = {}) => `<div class="f-card${o.on ? ' on' : ''}"><span class="id">${id}<span style="flex: 1"></span>${a}</span><span class="tt">${t}</span>${m ? `<span class="mt" style="display: flex; align-items: center; gap: 6px">${o.dot ? dotS(o.dot) : ''}${m}</span>` : ''}</div>`;
const col = (n, c, cards, w = 212) => `<div style="width: ${w}px; flex: none; display: flex; flex-direction: column; gap: 8px"><p style="display: flex; align-items: center; gap: 8px; font-size: 13px; font-weight: 600; padding: 4px 4px 2px">${n}<span style="color: var(--faint); font-weight: 500">${c}</span></p>${cards.join('')}</div>`;
const R = av('R', 1), Q = av('Q', 1), N = av('N', 1), S = av('SI'), A = av('AO'), U = '<span class="f-av none"></span>';
const tl = (items) => `<div class="f-tl">${items.map(([c, t, m, time]) => `<div class="e"><i style="background: ${c}"></i><span class="w">${t} <em>${m}</em></span><time>${time}</time></div>`).join('')}</div>`;
const workBar = (view) => `<div style="height: 48px; flex: none; display: flex; align-items: center; gap: 10px; padding: 0 16px 0 24px"><span class="f-seg"><button${view === 'Board' ? ' class="on"' : ''}>Board</button><button${view === 'List' ? ' class="on"' : ''}>List</button></span><button class="f-pill">${sv(I.filter, 14)}Filter</button><span style="flex: 1"></span><span style="font-size: 13px; color: var(--faint)">Synced with GitHub 1 min ago · 29 items</span></div>`;
out.WorkItem = desk('Work item, desktop', 'Work', 'Billing', `<main class="f-col">
${projHead('Work')}
${workBar('Board')}
<div style="flex: 1; min-height: 0; display: flex">
<div style="flex: 1; min-width: 0; overflow: hidden; display: flex; gap: 14px; padding: 4px 16px 16px 24px">
${col('Todo', 4, [card('BIL-219', 'Tax line on EU invoices', '', U), card('BIL-221', 'Stripe webhook timeouts', 'Queued for Rook', R), card('BIL-224', 'Remove v1 refunds endpoint', '', S)])}
${col('In progress', 3, [card('BIL-215', 'Currency rounding in reports', 'Run 43', R), card('BIL-220', 'Flaky payouts test', 'Rook asks you', R, { dot: W }), card('BIL-217', 'Card update flow on mobile web', '', S)])}
${col('In review', 2, [card('BIL-212', 'Retry failed payouts and move the PDF route', 'Approved · PR #218', R, { on: 1 }), card('BIL-210', 'Dunning email copy', 'CI failed · PR #214', A, { dot: D })])}
</div>
<aside style="width: 460px; flex: none; border-left: 1px solid var(--border); display: flex; flex-direction: column; min-height: 0; overflow: hidden">
<div style="height: 48px; flex: none; display: flex; align-items: center; gap: 8px; padding: 0 10px 0 24px"><span class="mono" style="font-size: 12px; color: var(--faint)">BIL-212 · GitHub #212</span><span style="flex: 1"></span><a class="f-btn" href="#">Open full page</a><button class="f-ib" aria-label="Close">${sv(I.x, 18)}</button></div>
<div style="padding: 4px 24px 0; display: flex; flex-direction: column; gap: 14px">
<p style="font-size: 20px; line-height: 26px; font-weight: 700">Retry failed payouts and move the PDF route</p>
<p style="display: flex; align-items: center; gap: 8px; font-size: 13px; color: var(--muted-foreground)">${dotS(V)}In review · Rook · PR #218</p>
<div class="f-box ok" style="padding: 14px 16px"><p style="font-size: 14px; line-height: 21px"><b style="font-weight: 600">Ready to merge.</b> <span style="color: var(--muted-foreground)">Ada approved and 5 checks passed. Rook cannot merge its own work.</span></p><div style="display: flex; gap: 8px"><button class="f-btn pri">Merge in GitHub${sv(I.ext, 14, 2)}</button><button class="f-btn">Ask Rook for a change</button></div></div>
<p style="font-size: 14px; line-height: 22px; color: var(--muted-foreground)">Failed payouts retry three times with back-off. The invoice PDF moves to the v2 route, and the old route redirects for the partner portal.</p>
<div class="f-kv"><span>Assignee</span><span style="display: flex; align-items: center; gap: 8px">${R}Rook</span><span>Owner</span><span>Priya Nair</span><span>Thread</span><span><a href="Thread.dc.html">Retry failed payouts</a></span><span>Spend</span><span>$3.10 of $10 · 2 runs</span></div>
<p style="font-size: 12px; font-weight: 600; color: var(--faint); padding-top: 4px">Activity</p>
${tl([[OK, 'Ada approved', '', '12:15'], ['var(--info)', 'Rook pushed a fix', 'log each retry', '11:52'], [W, 'Ada asked for a change', 'log each retry', '11:40'], ['var(--violet)', 'Rook opened PR #218', '', '10:21']])}
<a href="#" style="font-size: 13px; color: var(--muted-foreground)">Show all 9</a>
</div>
</aside>
</div>
</main>`);

// 5 · Project work, list view: grouped by what you must do.
const lRow = (id, t, d, who, w, o = {}) => `<div class="f-row" style="margin: 0 16px; min-height: 52px; padding: 8px 16px 8px 20px">${o.dot ? `<span class="dot" style="background: ${o.dot}; top: 22px"></span>` : ''}<span class="mono" style="width: 64px; flex: none; font-size: 12px; color: var(--faint)">${id}</span><span class="tx" style="flex-direction: row; align-items: baseline; gap: 12px"><span class="t${o.dot ? ' b' : ''}" style="font-size: 14px; flex: none; max-width: 460px">${t}</span><span class="d" style="flex: 1">${d}</span></span>${o.act || ''}${who}<span class="w" style="width: 64px; text-align: right; align-self: center; padding: 0">${w}</span></div>`;
const grp = (n, c) => `<p class="f-h" style="padding: 18px 36px 4px; display: flex; gap: 8px">${n}<span style="font-weight: 500">${c}</span></p>`;
const projectPanel = `<main class="f-col">
${projHead('Work')}
${workBar('List')}
<div style="flex: 1; min-height: 0; overflow: hidden; padding-bottom: 12px">
${grp('Needs you', 2)}
${lRow('BIL-220', 'Flaky payouts test', 'Rook asks which seed to keep', R, '6m', { dot: W, act: '<button class="f-btn" style="height: 28px">Answer</button>' })}
${lRow('BIL-210', 'Dunning email copy', 'CI failed on PR #214 · lint', A, '1h', { dot: D, act: '<button class="f-btn" style="height: 28px">Ask Rook to fix</button>' })}
${grp('In review', 1)}
${lRow('BIL-212', 'Retry failed payouts and move the PDF route', 'Approved · PR #218', R, '12:15')}
${grp('In progress', 2)}
${lRow('BIL-215', 'Currency rounding in reports', `<span style="display: inline-flex; align-items: center; gap: 6px">${live}Run 43</span>`, R, '20m')}
${lRow('BIL-217', 'Card update flow on mobile web', '', S, '2d')}
${grp('Todo', 4)}
${lRow('BIL-221', 'Stripe webhook timeouts', 'Queued for Rook', R, '3h')}
${lRow('BIL-219', 'Tax line on EU invoices', '', U, '1d')}
${lRow('BIL-224', 'Remove v1 refunds endpoint', '', S, '4d')}
<a href="#" style="display: block; padding: 8px 36px; font-size: 13px; color: var(--muted-foreground)">1 more</a>
${grp('Done', 18)}
<a href="#" style="display: block; padding: 4px 36px; font-size: 13px; color: var(--muted-foreground)">Show done items</a>
</div>
</main>`;
out.Project = desk('Project work, desktop', 'Work', 'Billing', projectPanel);

// 6 · Agent profile: list and detail, like the Inbox.
out.Agent = desk('Agent profile, desktop', 'Agents', '', `<section class="f-list" style="width: 340px">
<p class="f-ptitle">Agents<span style="flex: 1"></span><button class="f-btn" style="font-size: 13px">${sv(I.plus, 14, 2)}New agent</button></p>
<p class="f-psub">4 · 2 running</p>
${fRow('Rook', `${live}Billing · run 41`, '13m', { on: 1, lead: av('R', 1, ' style="width: 32px; height: 32px; border-radius: 9px; font-size: 13px"') })}
${fRow('Nightly deps', 'Mobile app · 80% of budget', '1h', { dot: W, lead: av('N', 1, ' style="width: 32px; height: 32px; border-radius: 9px; font-size: 13px"') })}
${fRow('Quill', 'Docs site · idle', '2d', { lead: av('Q', 1, ' style="width: 32px; height: 32px; border-radius: 9px; font-size: 13px"') })}
${fRow('Assistant', "Sam's space · personal", '2m', { lead: av('A', 1, ' style="width: 32px; height: 32px; border-radius: 9px; font-size: 13px"') })}
</section>
<main class="f-col" style="overflow: hidden">
${head(`<span class="crumb">Agents&nbsp;&nbsp;/</span><b>Rook</b><span class="grow"></span><button class="f-btn">${sv(I.ask, 16)}Ask Rook</button><button class="f-btn">Edit</button><button class="f-btn">Pause</button><button class="f-btn danger">Kill switch</button>`)}
<div style="max-width: 860px; padding: 28px 40px 0; display: flex; flex-direction: column; gap: 22px">
<div style="display: flex; align-items: center; gap: 16px">${av('R', 1, ' style="width: 52px; height: 52px; border-radius: 14px; font-size: 20px"')}<div style="display: flex; flex-direction: column; gap: 2px"><p style="font-size: 22px; line-height: 28px; font-weight: 700">Rook</p><p style="font-size: 14px; color: var(--muted-foreground); display: flex; align-items: center; gap: 8px">${live}Running · team agent of Billing · sponsor Priya Nair</p></div></div>
<div style="display: grid; grid-template-columns: repeat(3, 1fr); gap: 12px">
<div class="f-tile"><b>$18.40</b><span>of $60 this week · resets Monday</span><span style="height: 4px; border-radius: 2px; background: var(--field); margin-top: 8px; overflow: hidden"><span style="display: block; width: 31%; height: 100%; background: var(--primary)"></span></span></div>
<div class="f-tile"><b>14 of 16</b><span>PRs merged this month</span></div>
<div class="f-tile"><b>86</b><span>bench score · up 3</span></div>
</div>
<div style="display: grid; grid-template-columns: 1fr 1fr; gap: 40px">
<div><p class="f-h" style="padding: 0 0 4px">Access</p><div class="f-kv"><span>Acts as</span><span class="mono" style="font-size: 13px">rook@billing</span><span>Reads</span><span>Billing repos, inner-source list</span><span>Writes</span><span class="mono" style="font-size: 13px">billing-api, billing-web</span><span>Merges</span><span>Never · a human merges</span><span>Runs on</span><span>Billing nodes · sandbox</span></div>
<a href="#" class="f-fold q" style="margin-top: 12px">Brain: Claude Code · Sonnet 5.5 · 3 skills${sv(I.chev, 14)}</a></div>
<div><p class="f-h" style="padding: 0 0 4px">Recent runs</p>
${[['Run 44 · log each retry', 'Done', '$1.13', OK], ['Run 43 · currency rounding', 'Running', '$0.92', INFO], ['Run 41 · retry failed payouts', 'Done', '$1.97', OK], ['Run 39 · flaky payouts test', 'Asks you', '$0.40', W], ['Run 37 · refunds cleanup', 'Killed', '$6.80', D]].map(([t, s, c, k]) => `<div style="display: flex; align-items: center; gap: 10px; height: 38px; border-bottom: 1px solid var(--border); font-size: 14px"><span style="flex: 1; white-space: nowrap; overflow: hidden; text-overflow: ellipsis">${t}</span><span style="font-size: 13px; color: ${k === OK || k === INFO ? 'var(--muted-foreground)' : k}">${s}</span><span style="width: 48px; text-align: right; font-size: 13px; color: var(--faint)">${c}</span></div>`).join('')}
</div>
</div>
</div>
</main>`);

// 7 · Nodes: members, spaces, events.
const nodeRow = (n, d, leads, sb, st, c) => `<div style="display: grid; grid-template-columns: 22px 1fr 200px 120px 80px; align-items: center; min-height: 56px; border-bottom: 1px solid var(--border); font-size: 14px">${dotS(c)}<span style="display: flex; flex-direction: column; gap: 1px"><span style="font-weight: 500">${n}</span><span style="font-size: 13px; color: var(--muted-foreground)">${d}</span></span><span style="color: var(--muted-foreground)">${leads}</span><span style="color: var(--muted-foreground)">${sb}</span><span style="font-size: 13px; color: ${c === OK ? 'var(--muted-foreground)' : 'var(--faint)'}">${st}</span></div>`;
out.Nodes = desk('Nodes, desktop', 'Nodes', '', `<main class="f-col">
${head(`<b>Nodes</b><span class="st" style="padding-left: 6px">Ito studio mesh · 3 online</span><span class="grow"></span><button class="f-btn">Mesh settings</button><a class="f-btn pri" href="PairPhone.dc.html">${sv(I.plus, 16, 2)}Pair a node</a>`)}
<div style="flex: 1; min-height: 0; display: flex">
<div style="flex: 1; min-width: 0; padding: 20px 40px 0; display: flex; flex-direction: column">
<div style="display: grid; grid-template-columns: 22px 1fr 200px 120px 80px; font-size: 12px; font-weight: 600; color: var(--faint); padding-bottom: 6px; border-bottom: 1px solid var(--border)"><span></span><span>Node</span><span>Leads</span><span>Sandboxes</span><span>State</span></div>
${nodeRow('mini-1', 'Mac mini · macOS 26 · always on', "Billing, Sam's space", '2 of 4 in use', 'Online', OK)}
${nodeRow('ci-west-2', 'Linux VM · Azure · shared', 'Mobile app', '3 of 6 in use', 'Online', OK)}
${nodeRow('ada-mbp', 'MacBook Pro · Ada Okafor', 'Docs site', '0 of 2 in use', 'Online', OK)}
${nodeRow('sam-mbp', 'MacBook Pro · Sam Ito', 'Nothing now', 'Asleep', 'Asleep', 'var(--faint)')}
<p class="f-h" style="padding: 30px 0 6px">Spaces: who leads, who stands by</p>
${[['B', 'Billing', 'mini-1', 'ci-west-2', '0.2 s behind'], ['M', 'Mobile app', 'ci-west-2', 'mini-1', '0.1 s behind'], ['D', 'Docs site', 'ada-mbp', 'mini-1', '0.4 s behind'], ['S', "Sam's space", 'mini-1', 'none online', '1 copy only']].map(([l, n, ld, sb, lag]) => `<div style="display: grid; grid-template-columns: 1fr 200px 200px 120px; align-items: center; height: 44px; border-bottom: 1px solid var(--border); font-size: 14px"><span style="display: flex; align-items: center; gap: 10px"><span class="f-proj" style="all: unset; display: inline-flex"><span class="l" style="width: 20px; height: 20px; border-radius: 5px; background: var(--segment-on); font-size: 10px; font-weight: 600; display: inline-flex; align-items: center; justify-content: center; color: var(--muted-foreground)">${l}</span></span>${n}</span><span style="color: var(--muted-foreground)">Leader: ${ld}</span><span style="color: ${sb === 'none online' ? 'var(--warn)' : 'var(--muted-foreground)'}">Standby: ${sb}</span><span style="font-size: 13px; color: var(--faint)">${lag}</span></div>`).join('')}
<p style="font-size: 13px; line-height: 20px; color: var(--faint); padding-top: 14px; max-width: 640px">Writes that matter keep 2 copies: the leader and the standby. The standby takes over only after a 30 s grace window.</p>
</div>
<aside style="width: 340px; flex: none; border-left: 1px solid var(--border); padding: 20px 24px; display: flex; flex-direction: column; gap: 10px">
<p class="f-h" style="padding: 0 0 4px">Recent events</p>
${tl([[OK, 'sam-mbp handed Sam\'s space to mini-1', '', '3h'], [W, "Sam's space has one copy", '', '3h'], [OK, 'ada-mbp joined the mesh', '', 'Yest.'], ['var(--info)', 'ci-west-2 lent 2 sandboxes', '', 'Yest.'], [OK, 'Referee check passed', '', '1m']])}
<span style="flex: 1"></span>
<div style="border-top: 1px solid var(--border); padding-top: 12px; font-size: 13px; line-height: 19px; color: var(--muted-foreground)"><b style="font-weight: 600; color: var(--foreground)">This browser</b><br>Connected to mini-1 through ether.ito.studio · Cloudflare Access · signed in with Entra</div>
</aside>
</div>
</main>`);

// Overview
const card2 = (t, body) => `<div style="border: 1px solid var(--border); border-radius: 12px; padding: 20px 22px; display: flex; flex-direction: column; gap: 10px">${`<p style="font-size: 15px; font-weight: 600">${t}</p>`}${body}</div>`;
const li = (b, t) => `<p style="font-size: 13px; line-height: 20px; color: var(--muted-foreground)"><b style="font-weight: 600; color: var(--foreground)">${b}</b> ${t}</p>`;
out.Main = page('Overview', `<div class="f-panel" style="margin: 8px; flex-direction: column; padding: 40px 48px; gap: 28px; overflow: hidden">
<div style="display: flex; align-items: flex-start; gap: 16px"><span class="f-mark" style="width: 40px; height: 40px; border-radius: 11px; font-size: 20px">e</span><div style="flex: 1"><p style="font-size: 24px; line-height: 30px; font-weight: 700">Ether design · final draft</p><p style="font-size: 14px; color: var(--muted-foreground)">Round 3: the calm rules on the round 2 frame. Every screen has a desktop board and a phone board. One installable web app (PWA) serves both.</p></div><p style="font-size: 12px; color: var(--faint); text-align: right; line-height: 18px">2026-12-19<br>All names and data are made up</p></div>
<div style="display: grid; grid-template-columns: 1.15fr 1fr 1fr; gap: 16px">
${card2('Rules for every screen', [li('One job for each screen.', 'Everything else is one tap away.'), li('Three places.', 'Threads, Inbox, Work. New is the composer on Threads.'), li('Plain rows.', 'A title and one quiet line. No icon tiles, no badges, no boxes around lists.'), li('One decision box.', 'Only the one thing you must decide gets a tinted box.'), li('One accent.', 'Color only on what needs you (amber), what fails (red) and what runs (a blue live dot).'), li('Details on demand.', 'Cost, node, branch and step counts sit behind the Details button or a sheet.'), li('The frame.', 'The sidebar in its own shade, the content in one large rounded panel.')].join(''))}
${card2('Navigation', `<div style="display: grid; grid-template-columns: 90px 1fr 1fr; font-size: 13px; line-height: 19px">${[['', 'Desktop', 'Phone'], ['Main', 'Sidebar: Threads, Inbox, Work, projects', '3 tabs: Threads, Inbox, Work'], ['Create', 'New thread, N', 'The composer on Threads'], ['Detail', 'Peek at the right, then full page', 'Push screen, swipe back'], ['Run info', 'Details button', 'Sheet from the title'], ['Agents, nodes', 'Bottom of the sidebar', 'Avatar menu'], ['Answer', 'Reading pane in the Inbox', 'Buttons on the Inbox row']].map((r, i) => r.map(c => `<span style="padding: 7px 0; border-bottom: 1px solid var(--border); ${i === 0 ? 'font-weight: 600; color: var(--faint); font-size: 12px' : 'color: var(--muted-foreground)'}">${c}</span>`).join('')).join('')}</div>`)}
${card2('What came from where', [li('From round 2:', 'the panel frame, the breadcrumb header, project tabs, the board and the peek, the changes split, Compact and Detailed, Snooze, the timeline.'), li('From the calm proposal:', 'three places, plain rows, one decision box, details on demand, the phone avatar menu.'), li('New in round 3:', 'the pinned plan in a thread, the list view grouped by what you must do, the run details sheet.')].join(''))}
</div>
<div><p style="font-size: 15px; font-weight: 600; padding-bottom: 12px">Scenarios</p>
<div style="display: grid; grid-template-columns: repeat(4, 1fr); gap: 12px">${[['1', 'Start', 'One composer, the Inbox in one line, running and recent threads.'], ['2', 'Inbox', 'Questions, reviews and budget alerts. Answer in place.'], ['3', 'Thread with a live run', 'The conversation and the plan. Changes open as a split.'], ['4', 'Work item and the PR loop', 'The board with a peek: one decision, the activity.'], ['5', 'Project work', 'The list grouped by what you must do.'], ['6', 'Agent profile', 'Identity, access, budget, runs. Pause and the kill switch.'], ['7', 'Nodes and pairing', 'Who leads each space, who stands by. Pair with a QR code.']].map(([n, t, d]) => `<div style="border: 1px solid var(--border); border-radius: 10px; padding: 14px 16px; display: flex; flex-direction: column; gap: 4px"><span style="font-size: 12px; color: var(--faint)">${n}</span><b style="font-size: 14px; font-weight: 600">${t}</b><span style="font-size: 13px; line-height: 19px; color: var(--muted-foreground)">${d}</span></div>`).join('')}</div></div>
</div>`, 1440, 900, 'f-desk');

// ───────────── Phone parts ─────────────
const status = `<div class="m-status"><span>9:41</span><span class="ic" aria-hidden="true">
<svg width="18" height="12" viewBox="0 0 18 12" fill="currentColor"><rect x="0" y="8" width="3" height="4" rx="1"/><rect x="5" y="5.5" width="3" height="6.5" rx="1"/><rect x="10" y="3" width="3" height="9" rx="1"/><rect x="15" y="0" width="3" height="12" rx="1"/></svg>
<svg width="16" height="12" viewBox="0 0 16 12" fill="currentColor"><path d="M8 2.4c2.3 0 4.4.9 6 2.4l1.2-1.3A10.4 10.4 0 0 0 8 .6 10.4 10.4 0 0 0 .8 3.5L2 4.8a8.6 8.6 0 0 1 6-2.4Zm0 3.6c1.3 0 2.6.5 3.5 1.4l1.2-1.3A6.7 6.7 0 0 0 8 4.2a6.7 6.7 0 0 0-4.7 1.9l1.2 1.3C5.4 6.5 6.7 6 8 6Zm0 3.5a1.3 1.3 0 1 0 0 2.5A1.3 1.3 0 0 0 8 9.5Z"/></svg>
<svg width="27" height="13" viewBox="0 0 27 13" fill="none"><rect x="0.5" y="0.5" width="23" height="12" rx="3.5" stroke="currentColor" opacity="0.4"/><rect x="2" y="2" width="17" height="9" rx="2" fill="currentColor"/><path d="M25 4.5v4a2 2 0 0 0 0-4Z" fill="currentColor" opacity="0.4"/></svg>
</span></div>`;
const tabs = (on) => `<nav class="c-tabbar" aria-label="Main">${[['Threads', 'StartPhone', I.threads], ['Inbox', 'InboxPhone', I.inbox], ['Work', 'ProjectPhone', I.work]].map(([n, h, ic]) => `<a class="c-tab${n === on ? ' on' : ''}" href="${h}.dc.html">${sv(ic, 26, n === on ? 2 : 1.6)}${n}${n === 'Inbox' ? '<span class="pip"></span>' : ''}</a>`).join('')}</nav>`;
const home = '<div class="c-home" aria-hidden="true"></div>';
const row = (t, d, w, opt = {}) => `<${opt.href ? `a href="${opt.href}"` : 'div'} class="c-row"${opt.style ? ` style="${opt.style}"` : ''}>${opt.dot ? `<span class="c-dot" style="background: ${opt.dot}"></span>` : ''}${opt.lead || ''}<span class="tx"><span class="t"${opt.dot ? ' style="font-weight: 600"' : ''}>${t}</span><span class="d" style="display: flex; align-items: center; gap: 8px">${d}</span>${opt.extra || ''}</span>${w ? `<span class="w">${w}</span>` : ''}${opt.chev ? `<span style="color: var(--faint)">${sv(I.chev, 18)}</span>` : ''}</${opt.href ? 'a' : 'div'}>`;
const phone = (t, body) => page(t, body, 390, 844, 'ph-root');
const me = '<a class="c-me" href="MenuPhone.dc.html">SI</a>';
const cLive = '<span class="c-live"></span>';
const field = (ph, right) => `<div class="c-comp"><div class="c-field">${ph}${right}</div></div>`;

// 1 · Threads home
const startBody = `<div class="c-nav">${me}<span style="flex: 1"></span><button class="c-ic" aria-label="Search">${sv(I.search, 22)}</button></div>
<div class="c-scroll">
<p class="c-title">Threads</p>
<p class="c-sub">Sam's space${sv(I.down, 16)}</p>
<a href="InboxPhone.dc.html" style="margin: 8px 16px 4px; display: flex; align-items: center; gap: 10px; padding: 12px 14px; border-radius: 12px; background: var(--warn-bg); color: var(--foreground); font-size: 15px"><span style="width: 8px; height: 8px; border-radius: 4px; background: var(--warn)"></span><b style="font-weight: 600">3 need you</b><span style="flex: 1; color: var(--muted-foreground); white-space: nowrap; overflow: hidden; text-overflow: ellipsis">Keep the old PDF route?</span>${sv(I.chev, 16)}</a>
<p class="c-h" style="padding-top: 18px">Running</p>
${row('Retry failed payouts', `${cLive}Rook · step 6 of ~9`, '13m', { href: 'ThreadPhone.dc.html' })}
${row('Bump React Native to 0.82', `${cLive}Nightly deps · CI 3 of 5`, '40m', { href: 'ThreadPhone.dc.html' })}
<p class="c-h">Recent</p>
${row('Why do payouts fail on Mondays?', 'You and Assistant', '2h', { href: 'ThreadPhone.dc.html' })}
${row('Docs site nav cleanup', 'Quill opened PR #41', 'Yesterday', { href: 'ThreadPhone.dc.html' })}
</div>
${field(`<span class="c-round" style="background: var(--segment-on); color: var(--foreground)">${sv(I.plus, 20)}</span><span class="ph">Start a task or ask</span>`, `<span class="c-round" style="color: var(--muted-foreground)">${sv(I.mic, 20)}</span>`)}
${tabs('Threads')}
${home}`;
out.StartPhone = phone('Threads, phone', `${status}\n${startBody}`);

// 2 · Inbox: answer in place; swipe to snooze or clear.
out.InboxPhone = phone('Inbox, phone', `${status}
<div class="c-nav">${me}<span style="flex: 1"></span><button class="c-tb q" style="padding: 0 10px">Select</button></div>
<div class="c-scroll">
<p class="c-title">Inbox</p>
<p class="c-sub">3 need you</p>
${row('Keep the old PDF route?', 'Rook · Billing', '4m', { dot: W, extra: '<span style="font-size: 15px; line-height: 21px; color: var(--muted-foreground); white-space: normal; padding-top: 4px">The old route still gets 40 calls a day from the partner portal.</span><span style="display: flex; gap: 20px; padding-top: 6px"><button class="c-tb">Keep as redirect</button><button class="c-tb">Remove it</button><button class="c-tb q">Reply</button></span>' })}
<div style="position: relative; overflow: hidden">
<div style="position: absolute; inset: 0; display: flex; justify-content: flex-start"><span style="width: 88px; background: var(--primary); color: #fff; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 2px; font-size: 12px; font-weight: 500">${sv(I.snooze, 20)}Snooze</span></div>
<div style="transform: translateX(88px); background: var(--background); border-top: 1px solid var(--border)">${row('Review PR #218', 'Rook · Billing · CI passed', '22m', { dot: W, href: 'WorkItemPhone.dc.html' })}</div>
</div>
<div style="border-top: 1px solid var(--border); margin-left: 20px"></div>
${row('Nightly deps is at 80% of budget', 'Mobile app · $32 of $40', '1h', { dot: W, href: 'AgentPhone.dc.html' })}
<p class="c-h">Updates</p>
${row('12 updates', 'CI fixed on #96, Quill finished, and 10 more', '', { chev: 1 })}
</div>
${tabs('Inbox')}
${home}`);

// 3 · Thread: the conversation, a pinned plan line, details in a sheet.
const threadPhoneBody = `<div class="c-nav"><a class="c-back" href="StartPhone.dc.html">${sv(I.back, 26, 2)}</a><a class="mid" href="ThreadPhoneSession.dc.html" style="pointer-events: auto; color: var(--foreground)"><b>Retry failed payouts</b><span style="display: inline-flex; align-items: center; gap: 4px">Rook is working${sv(I.down, 12, 2)}</span></a><span style="flex: 1"></span><button class="c-ic" aria-label="Changes, 6 files">${sv(I.files, 22)}</button></div>
<a href="ThreadPhoneSession.dc.html" style="margin: 2px 16px 0; display: flex; align-items: center; gap: 10px; height: 40px; padding: 0 14px; border-radius: 12px; background: var(--field); color: var(--foreground); font-size: 14px"><span style="display: flex; gap: 3px">${[1, 1, 2, 0].map(s => `<span style="width: 14px; height: 4px; border-radius: 2px; background: ${s === 1 ? 'var(--ok)' : s === 2 ? 'var(--info)' : 'var(--input)'}"></span>`).join('')}</span><span style="flex: 1; white-space: nowrap; overflow: hidden; text-overflow: ellipsis">Plan 3 of 4 · keep the old route</span><span style="color: var(--faint)">${sv(I.chev, 16)}</span></a>
<div class="c-scroll" style="justify-content: flex-end; gap: 18px; padding: 0 20px 16px; font-size: 17px; line-height: 25px">
<div style="align-self: flex-end; max-width: 290px; border-radius: 20px 20px 6px 20px; background: var(--segment-on); padding: 10px 14px; font-size: 16px; line-height: 22px">Failed payouts should retry three times with back-off. Move the invoice PDF to the new route.</div>
<p>I will add a retry queue to the payouts worker, move the PDF to the v2 route, and update the tests. Then I open a PR.</p>
<a href="#" style="font-size: 15px; color: var(--muted-foreground); display: flex; align-items: center; gap: 4px">Edited 6 files · 212 tests passed${sv(I.chev, 16)}</a>
<p style="font-size: 15px; color: var(--muted-foreground)">You answered: keep the old route as a redirect.</p>
<p style="display: flex; align-items: center; gap: 12px; font-size: 15px; color: var(--muted-foreground)">${cLive}Adding the redirect</p>
</div>
${field('<span class="ph" style="padding-left: 10px">Steer Rook</span>', `<span class="c-round" style="color: var(--muted-foreground)">${sv(I.mic, 20)}</span><span class="c-round" style="background: var(--foreground)" aria-label="Stop"><span style="width: 12px; height: 12px; border-radius: 3px; background: var(--background)"></span></span>`)}
${home}`;
out.ThreadPhone = phone('Thread, phone', `${status}\n${threadPhoneBody}`);

// 3 · Run details sheet: everything the thread hides.
const sRow = (k, v, chev) => `<div style="display: flex; align-items: center; gap: 12px; min-height: 48px; border-bottom: 1px solid var(--border); font-size: 16px"><span style="width: 104px; color: var(--muted-foreground); flex: none">${k}</span><span style="flex: 1; min-width: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis">${v}</span>${chev ? `<span style="color: var(--faint)">${sv(I.chev, 16)}</span>` : ''}</div>`;
out.ThreadPhoneSession = phone('Run details sheet, phone', `${status}
${threadPhoneBody}
<div style="position: absolute; inset: 0; background: rgba(0,0,0,0.5); z-index: 1"></div>
<div style="position: absolute; left: 0; right: 0; bottom: 0; top: 118px; z-index: 2; background: var(--card); border-radius: 16px 16px 0 0; display: flex; flex-direction: column; padding: 8px 20px 34px">
<span style="align-self: center; width: 36px; height: 5px; border-radius: 3px; background: var(--input); margin-bottom: 14px"></span>
<div style="display: flex; align-items: center; gap: 10px"><b style="font-size: 20px; line-height: 26px; font-weight: 700; flex: 1">Run 41</b><span style="display: inline-flex; align-items: center; gap: 8px; font-size: 14px; color: var(--muted-foreground)">${cLive}Working · 13 min</span></div>
<p class="c-h" style="padding: 18px 0 6px">Plan</p>
${plan(PLAN.map(([s, t]) => [s, t.replace(/<span[^>]*>|<\/span>/g, '')]))}
<p class="c-h" style="padding: 18px 0 0">Details</p>
${sRow('Agent', 'Rook · acts as rook@billing', 1)}
${sRow('Work item', 'BIL-212', 1)}
${sRow('Spend', '$1.97 of $10 · Sonnet 5.5')}
${sRow('Node', 'ci-west-2 · team node')}
${sRow('Branch', '<span class="mono" style="font-size: 14px">rook/bil-212</span> · not pushed')}
<span style="flex: 1"></span>
<div style="display: flex; gap: 10px"><button class="c-cta" style="background: var(--segment-on); color: var(--foreground)">${sv(I.files, 18)}6 changes</button><button class="c-cta" style="background: var(--danger-bg); color: var(--danger)">Stop run</button></div>
</div>`);

// 4 · Work item
out.WorkItemPhone = phone('Work item, phone', `${status}
<div class="c-nav"><a class="c-back" href="ProjectPhone.dc.html">${sv(I.back, 26, 2)}Work</a><span style="flex: 1"></span><button class="c-ic" aria-label="More">${sv(I.dots, 22)}</button></div>
<div class="c-scroll">
<p class="c-title" style="font-size: 26px; line-height: 32px; padding-top: 8px">Retry failed payouts and move the PDF route</p>
<p class="c-sub" style="padding-top: 6px; gap: 8px"><span style="width: 8px; height: 8px; border-radius: 4px; background: var(--violet)"></span>In review · Rook · PR #218</p>
<p style="padding: 12px 20px 0; font-size: 17px; line-height: 25px; color: var(--muted-foreground)">Failed payouts retry three times with back-off. The invoice PDF moves to the v2 route, and the old route redirects for the partner portal.</p>
<p class="c-h" style="padding-top: 26px">Activity</p>
${row('Ada approved', 'PR #218', '12:15')}
${row('Rook pushed a fix', 'Log each retry', '11:52')}
${row('Ada asked for a change', 'Log each retry', '11:40')}
<a href="#" style="padding: 12px 20px; font-size: 15px; color: var(--link)">Show all 9</a>
</div>
<div style="flex: none; padding: 8px 16px 34px; display: flex; flex-direction: column; gap: 8px; align-items: center">
<span style="font-size: 13px; color: var(--muted-foreground)">Approved · 5 checks passed</span>
<button class="c-cta">Merge in GitHub${sv(I.ext, 18, 2)}</button>
</div>
${home}`);

// 5 · Work
out.ProjectPhone = phone('Work, phone', `${status}
<div class="c-nav">${me}<span style="flex: 1"></span><button class="c-ic" aria-label="Search">${sv(I.search, 22)}</button><button class="c-ic" aria-label="New item">${sv(I.plus, 24)}</button></div>
<div class="c-scroll">
<p class="c-title">Work</p>
<p class="c-sub">Billing${sv(I.down, 16)}</p>
<p class="c-h" style="padding-top: 14px">Needs you</p>
${row('Flaky payouts test', 'BIL-220 · Rook asks a question', '', { dot: W, href: 'WorkItemPhone.dc.html' })}
${row('Dunning email copy', 'BIL-210 · CI failed', '', { dot: D, href: 'WorkItemPhone.dc.html' })}
<p class="c-h">In review</p>
${row('Retry failed payouts', 'BIL-212 · Rook · approved', '', { href: 'WorkItemPhone.dc.html' })}
<p class="c-h">In progress</p>
${row('Currency rounding in reports', `${cLive}BIL-215 · Rook · run 43`, '', { href: 'WorkItemPhone.dc.html' })}
${row('Card update flow on mobile web', 'BIL-217 · Sam', '', { href: 'WorkItemPhone.dc.html' })}
<a href="#" style="padding: 14px 20px; font-size: 15px; color: var(--link)">Todo · 4</a>
</div>
${tabs('Work')}
${home}`);

// 6 · Agent profile
const pTile = (b, s) => `<div style="flex: 1; border-radius: 14px; background: var(--field); padding: 12px 14px; display: flex; flex-direction: column; gap: 2px"><b style="font-size: 20px; line-height: 26px; font-weight: 700">${b}</b><span style="font-size: 13px; line-height: 17px; color: var(--muted-foreground)">${s}</span></div>`;
out.AgentPhone = phone('Agent profile, phone', `${status}
<div class="c-nav"><a class="c-back" href="MenuPhone.dc.html">${sv(I.back, 26, 2)}Agents</a><span style="flex: 1"></span><button class="c-ic" aria-label="More">${sv(I.dots, 22)}</button></div>
<div class="c-scroll">
<div style="display: flex; align-items: center; gap: 14px; padding: 8px 20px 0"><span class="f-av ag" style="width: 56px; height: 56px; border-radius: 16px; font-size: 22px">R</span><div><p style="font-size: 26px; line-height: 32px; font-weight: 700">Rook</p><p style="font-size: 15px; color: var(--muted-foreground); display: flex; align-items: center; gap: 8px">${cLive}Running · Billing</p></div></div>
<div style="display: flex; gap: 10px; padding: 18px 20px 0"><button class="c-cta" style="height: 44px; font-size: 16px">Ask Rook</button><button class="c-cta" style="height: 44px; font-size: 16px; background: var(--segment-on); color: var(--foreground)">Pause</button></div>
<div style="display: flex; gap: 10px; padding: 14px 20px 0">${pTile('$18.40', 'of $60 this week')}${pTile('14 of 16', 'PRs merged')}</div>
<p class="c-h">Recent runs</p>
${row('Log each retry', 'Run 44 · $1.13', 'Done')}
${row('Currency rounding', `${cLive}Run 43 · $0.92`, '20m')}
${row('Flaky payouts test', 'Run 39 · asks you', '', { dot: W })}
<p class="c-h">Setup</p>
${row('Access', 'Acts as rook@billing · never merges', '', { chev: 1 })}
${row('Brain', 'Claude Code · Sonnet 5.5', '', { chev: 1 })}
</div>
${home}`);

// 6 · Avatar menu: the places that are not tabs.
const mRow = (ic, t, d, href) => `<a href="${href}" style="display: flex; align-items: center; gap: 14px; min-height: 54px; padding: 0 4px; border-bottom: 1px solid var(--border); color: var(--foreground); font-size: 17px"><span style="color: var(--muted-foreground); display: inline-flex">${sv(ic, 22)}</span><span style="flex: 1">${t}</span><span style="font-size: 15px; color: var(--muted-foreground)">${d}</span><span style="color: var(--faint)">${sv(I.chev, 16)}</span></a>`;
out.MenuPhone = phone('Avatar menu, phone', `${status}
${startBody}
<div style="position: absolute; inset: 0; background: rgba(0,0,0,0.5); z-index: 1"></div>
<div style="position: absolute; left: 0; right: 0; bottom: 0; top: 300px; z-index: 2; background: var(--card); border-radius: 16px 16px 0 0; display: flex; flex-direction: column; padding: 8px 20px 34px">
<span style="align-self: center; width: 36px; height: 5px; border-radius: 3px; background: var(--input); margin-bottom: 16px"></span>
<div style="display: flex; align-items: center; gap: 12px; padding-bottom: 12px"><span class="c-me" style="margin: 0; width: 44px; height: 44px; border-radius: 22px; font-size: 15px">SI</span><div style="flex: 1"><p style="font-size: 17px; font-weight: 600">Sam Ito</p><p style="font-size: 14px; color: var(--muted-foreground)">Sam's space · Ito studio</p></div><button class="c-tb">Switch</button></div>
${mRow(I.agent, 'Agents', '2 running', 'AgentPhone.dc.html')}
${mRow(I.node, 'Nodes', '3 online', 'PairPhone.dc.html')}
${mRow(I.spend, 'Spend', '$4.12 today', '#')}
${mRow(I.gear, 'Settings', '', '#')}
</div>`);

// 7 · Pair a node
out.PairPhone = phone('Pair a node, phone', `${status}
<div class="c-nav"><a class="c-back" href="MenuPhone.dc.html">${sv(I.back, 26, 2)}Nodes</a><span style="flex: 1"></span><button class="c-tb" style="padding: 0 10px">Type code</button></div>
<div class="c-scroll" style="align-items: center; padding: 0 28px">
<p class="c-title" style="align-self: stretch; padding: 4px 0 2px">Pair a node</p>
<p style="align-self: stretch; font-size: 16px; line-height: 23px; color: var(--muted-foreground)">On the new computer, run <span class="mono" style="font-size: 14px; color: var(--foreground)">ether pair</span> and scan this code. Or type the code there.</p>
<div style="margin-top: 26px; width: 236px; height: 236px; border-radius: 20px; background: #fff; position: relative; flex: none">${qr.replace('inset: 45px', 'inset: 18px')}</div>
<p class="mono" style="margin-top: 22px; font-size: 26px; letter-spacing: 0.12em">K7F-29Q</p>
<p style="font-size: 14px; color: var(--faint); padding-top: 4px">The code expires in 9 min</p>
<span style="flex: 1"></span>
<p style="align-self: stretch; font-size: 14px; line-height: 20px; color: var(--muted-foreground); padding-bottom: 16px">The node joins the Ito studio mesh. It leads nothing until you give it a space.</p>
</div>
${home}`);

// ───────────── 8 · Quick chat (desktop only) ─────────────
const AS = '<span class="f-av ag" style="background: var(--foreground); color: var(--background); border-radius: 7px; width: 22px; height: 22px; font-size: 10px">A</span>';
const qHeads = (on) => `<div class="q-heads">${[['quick', `${sv(I.ask, 12, 2)}Assistant · now`], ['test', `${sv(I.ask, 12, 2)}Flaky test`], ['rook', `<span style="width: 7px; height: 7px; border-radius: 4px; background: var(--warn)"></span>Rook asks`]].map(([k, t]) => `<span class="q-head${k === on ? ' on' : ''}">${t}</span>`).join('')}<span class="q-head" style="padding: 0 7px" aria-label="New quick chat">${sv(I.plus, 13, 2)}</span></div>`;
const qTop = (title, docked) => `<div class="q-top">${AS}<b>${title}</b><button class="q-ib" aria-label="${docked ? 'Float' : 'Dock at the right'}">${sv(I.panel, 16)}</button>${docked ? '' : `<button class="q-ib" aria-label="Minimize">${sv('<path d="M6 12h12"/>', 16, 2)}</button>`}<button class="q-ib" aria-label="Close">${sv(I.x, 16)}</button></div>`;
const qFoot = (ph, note) => `<div class="q-foot"><div class="q-field"><span class="q-ib" aria-label="Add the selection">${sv('<circle cx="12" cy="12" r="3.5"/><path d="M15.5 12v1.5a2.5 2.5 0 0 0 5 0V12a8.5 8.5 0 1 0-3.3 6.7"/>', 16)}</span><span style="flex: 1">${ph}</span><span style="font-size: 12px; color: var(--faint); padding-right: 4px">Fast</span><span class="q-send">${sv(I.send, 14, 2.2)}</span></div><p class="q-note">${note}</p></div>`;
const KEEP = `Quick chats close after 24 h.<span style="flex: 1"></span><a href="#" style="color: var(--muted-foreground)">Keep as thread</a>`;

// A · Floating, on the Work board: a question about the data on this page. The answer points at cards.
out.QuickChat = page('Quick chat, floating', `${side('Work', 'Billing')}
<div class="f-panel"><main class="f-col">
${projHead('Work')}
${workBar('Board')}
<div style="flex: 1; min-width: 0; overflow: hidden; display: flex; gap: 14px; padding: 4px 16px 16px 24px">
${col('Todo', 4, [card('BIL-219', 'Tax line on EU invoices', '', U), card('BIL-221', 'Stripe webhook timeouts', 'Queued for Rook', R), card('BIL-224', 'Remove v1 refunds endpoint', '', S)])}
${col('In progress', 3, [card('BIL-215', 'Currency rounding in reports', 'Run 43', R), card('BIL-220', 'Flaky payouts test', 'Rook asks you', R, { dot: W }).replace('f-card', 'f-card hl'), card('BIL-217', 'Card update flow on mobile web', '', S)])}
${col('In review', 2, [card('BIL-212', 'Retry failed payouts and move the PDF route', 'Approved · PR #218', R), card('BIL-210', 'Dunning email copy', 'CI failed · PR #214', A, { dot: D }).replace('f-card', 'f-card hl')])}
${col('Done', 18, [card('BIL-208', 'Upgrade stripe-node to v19', 'PR #209', R), card('BIL-207', 'Refund audit log', 'PR #205', S)])}
</div>
</main></div>
<div class="q-pop">
${qHeads('quick')}
${qTop('Assistant')}
<div class="q-body">
<span class="q-ctx">${sv(I.work, 13)}On this page: Billing · Work board · 29 items</span>
<div class="q-me">What is stuck, and why?</div>
<p class="q-tool">${sv(I.check, 12, 2.2)}Read the board and 2 runs · 0.9 s</p>
<p>Two items are stuck. The rest move, and BIL-215 runs now.</p>
<div class="q-ref"><span class="id">BIL-210</span><span class="tx"><b style="font-weight: 600">Dunning email copy</b><span>CI failed 1 h ago: a lint error in <span class="mono" style="font-size: 12px">email/dunning.ts</span>. Rook can fix it.</span></span></div>
<div class="q-ref"><span class="id">BIL-220</span><span class="tx"><b style="font-weight: 600">Flaky payouts test</b><span>Rook waits 6 min for your answer: which seed to keep.</span></span></div>
<div class="q-acts"><button class="q-act">Ask Rook to fix BIL-210</button><button class="q-act">Answer Rook</button></div>
</div>
${qFoot('Ask about this page', KEEP)}
</div>`, 1440, 900, 'f-desk');

// B · Docked at the right: the page gets narrower. A code question opens a sandbox; a fix hands off to a thread.
const dockedList = projectPanel.replace('class="f-row" style="margin: 0 16px; min-height: 52px; padding: 8px 16px 8px 20px"><span class="dot" style="background: var(--warn)', 'class="f-row on" style="margin: 0 16px; min-height: 52px; padding: 8px 16px 8px 20px"><span class="dot" style="background: var(--warn)');
out.QuickChatDock = page('Quick chat, docked', `${side('Work', 'Billing')}
<div class="f-panel">${dockedList}</div>
<aside class="q-dock">
${qHeads('test')}
${qTop('Why does the payouts test flake?', 1)}
<div class="q-body">
<span class="q-ctx">${sv(I.work, 13)}Billing · Work list · BIL-220 selected</span>
<div class="q-me">Why does this test flake?</div>
<p class="q-tool">${sv(I.check, 12, 2.2)}Opened a read-only sandbox on mini-1 · 1.4 s</p>
<p class="q-tool">${sv(I.check, 12, 2.2)}Searched the repo, ran the test 20 times · 11 s</p>
<p>The test fails 3 times in 20. It uses the real clock, and the back-off in <span class="mono" style="font-size: 12px">retry-queue.ts</span> sometimes waits past the 2 s timeout.</p>
<div class="code" style="font-size: 12px; line-height: 18px; padding: 8px 10px; border-radius: 8px; white-space: pre"><span style="color: var(--faint)">test/payouts.test.ts:88</span>
await queue.drain({ timeout: 2000 })</div>
<div class="f-box" style="padding: 12px 14px; gap: 8px; background: var(--field); border-color: var(--border)"><p style="font-size: 13px; line-height: 19px; color: var(--muted-foreground)">A fix changes code. Quick chats only read. Rook can take this chat and the findings into a new thread.</p><div class="q-acts"><button class="q-act pri">Start a thread with Rook</button><button class="q-act">Keep as thread</button></div></div>
</div>
${qFoot('Ask a follow-up', 'Docked chats stay open when you change pages.')}
</aside>`, 1440, 900, 'f-desk');

// C · An agent question in the chat: answer it from any page. The launcher shows the count when closed.
const pop = `<div class="q-pop" style="height: 470px">
${qHeads('rook')}
<div class="q-top">${av('R', 1, ' style="width: 22px; height: 22px; border-radius: 7px; font-size: 10px"')}<b>Rook · Retry failed payouts</b><button class="q-ib" aria-label="Open the thread">${sv(I.ext, 15)}</button><button class="q-ib" aria-label="Minimize">${sv('<path d="M6 12h12"/>', 16, 2)}</button><button class="q-ib" aria-label="Close">${sv(I.x, 16)}</button></div>
<div class="q-body">
<p class="q-tool">${live}Run 41 waits for you · Billing · BIL-212</p>
<p style="font-size: 15px; font-weight: 600">Keep the old PDF route?</p>
<p style="color: var(--muted-foreground)">The old route <span class="mono" style="font-size: 12px">/invoices/:id/pdf</span> still gets 40 calls a day from the partner portal. I can keep it as a redirect, or remove it in this PR.</p>
<div class="q-acts"><button class="q-act pri">Keep as redirect</button><button class="q-act">Remove it</button></div>
</div>
${qFoot('Or write an answer', 'This is the thread itself. Your answer goes to Rook.').replace('<span style="font-size: 12px; color: var(--faint); padding-right: 4px">Fast</span>', '')}
</div>`;
out.QuickChatAsk = out.Nodes.replace('\n</div>\n</x-dc>', `\n${pop}\n</div>\n</x-dc>`).replace('<title>Nodes, desktop</title>', '<title>Quick chat, agent question</title>');

for (const [n, h] of Object.entries(out)) fs.writeFileSync(path.join(P, n + '.dc.html'), h);

// canvas.json: one current set; the calm row goes away.
const cj = JSON.parse(fs.readFileSync(path.join(P, 'canvas.json'), 'utf8'));
const calm = ['CalmHomePhone', 'CalmInboxPhone', 'CalmThreadPhone', 'CalmWorkPhone', 'CalmWorkItemPhone', 'CalmInbox'].map(n => n + '.dc.html');
for (const c of calm) { delete cj.boards[c]; cj.order = cj.order.filter(o => o !== c); if (fs.existsSync(path.join(P, c))) fs.unlinkSync(path.join(P, c)); }
delete cj.notes.r8; delete cj.notes.calm;
const T = { 'Start.dc.html': '1 Threads home · desktop', 'StartPhone.dc.html': '1 Threads · phone', 'ThreadPhoneSession.dc.html': '3 Run details sheet · phone', 'Project.dc.html': '5 Project work, list · desktop', 'ProjectPhone.dc.html': '5 Work · phone' };
for (const [k, v] of Object.entries(T)) cj.boards[k].title = v;
cj.boards['MenuPhone.dc.html'] = { x: 1990, y: 7800, w: 390, h: 844, title: '6 Avatar menu · phone' };
if (!cj.order.includes('MenuPhone.dc.html')) cj.order.splice(cj.order.indexOf('AgentPhone.dc.html') + 1, 0, 'MenuPhone.dc.html');
cj.boards['Main.dc.html'].title = 'Overview · final draft';
cj.notes.r1.text = '1 · Start (Threads home)';
cj.notes.next.text = 'Open items for round 4\n\n• Install coach: iOS has no install prompt; push and badge work only from the Home Screen app\n• Changes ordered for reading: key files first, tests and generated files muted\n• PR card with auto-fix for CI and review comments\n• Project overview with Ask the project\n• Spend page, First run, failure screens\n• Phone: offline queue for messages; keyboard-safe composer\n• Light theme check on every board\n\nRound 3 (this draft): the calm rules on the round 2 frame. See the Overview board.';
// Row 8: quick chat
const qy = 10400;
[['QuickChat', '8 Quick chat, floating · a question about the page'], ['QuickChatDock', '8 Quick chat, docked · a code question and the hand-off'], ['QuickChatAsk', '8 Quick chat · answer an agent from any page']].forEach(([n, t], i) => {
  cj.boards[n + '.dc.html'] = { x: i * 1520, y: qy, w: 1440, h: 900, title: t, expand: 'fill' };
  if (!cj.order.includes(n + '.dc.html')) cj.order.push(n + '.dc.html');
});
cj.notes.r8 = { x: 0, y: qy - 260, text: '8 · Quick chat (desktop only, proposal)', kind: 'title1', maxW: 2400 };
cj.notes.quick = { x: 4560, y: qy, w: 560, fill: 'green', text: 'Quick chat: UI rules\n\n1. One surface, two states. Floating at the bottom right (400 × 620). One click docks it at the right as its own rounded panel. Ctrl+J opens it; Ctrl+Shift+J docks it.\n2. Floating covers the page and changes no layout. Docked makes the content panel narrower. Under 1280 px it can only float.\n3. When docked, a peek or a changes split opens inside the content panel, as before. There is never more than one column at the right of the page.\n4. The chat knows the page: a context chip shows what it sees (project, view, filter, selection). Remove the chip to ask without it. Answers point at items, and the page shows a ring around them.\n5. Heads at the top switch between open chats. A head is a quick chat or a real thread (for example Rook asks). A thread head is the thread itself, not a copy.\n6. Quick chats only read. A change goes to a thread: Start a thread with an agent, or Keep as thread. Quick chats are not in Threads and close after 24 h.\n7. The Inbox stays the list of what needs you. The chat shows only what you opened, or an agent question you chose to answer there.\n8. Not on the phone. There, a thread is already full screen; a later "Ask about this" can open a normal thread sheet.' };
cj.notes.quickbe = { x: 4560, y: qy + 720, w: 560, fill: 'green', text: 'Quick chat: backend proposal\n\n• It is the Assistant of your space in a light mode, not a new agent. It acts as you, read-only.\n• Tier 1, no sandbox (most questions, time to first word ≈ model latency): a warm process in the node service. Tools: read the page context, search threads, work items, runs and spend through the Ether API, read repo files from the node git mirror.\n• Tier 2, only when a question needs a file system: take a sandbox from a warm pool (one ready on each node, read-only mount of the mirror), about 1 to 2 s. The chat shows "Opened a read-only sandbox". Idle stop after 10 min.\n• Page context: each page gives a small JSON (view, project, filter, visible ids, selection). The model gets it as the first tool result, not as a screenshot.\n• Fast model by default; a bigger model on request.\n• Storage: quick chats in the local store with a 24 h TTL, no run record. The cost goes to your spend.\n• Hand-off: Start a thread creates a normal agent run with its own Agent ID, and the chat text and findings as the brief.' };
fs.writeFileSync(path.join(P, 'canvas.json'), JSON.stringify(cj));
console.log('wrote', Object.keys(out).join(' '));
