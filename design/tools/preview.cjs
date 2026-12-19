// Local preview: render the .dc.html boards to plain HTML and PNG (headless Chrome).
// Usage: node preview.cjs [Board ...]   (default: all boards in canvas.json)
const fs = require('fs'), path = require('path'), { execFileSync } = require('child_process');
const root = __dirname, proj = path.join(root, 'project'), out = path.join(root, 'out');
fs.mkdirSync(out, { recursive: true });
const canvas = JSON.parse(fs.readFileSync(path.join(proj, 'canvas.json'), 'utf8'));
const chrome = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const css = fs.readFileSync(path.join(root, 'ether.css'), 'utf8');

function get(scope, expr) { return expr.trim().split('.').reduce((o, k) => (o == null ? undefined : o[k]), scope); }
function holes(s, scope) { return s.replace(/\{\{([^}]+)\}\}/g, (m, e) => { const v = get(scope, e); return v == null ? '' : String(v); }); }
function render(s, scope) {
  let res = '', i = 0;
  for (;;) {
    const a = s.indexOf('<sc-for', i);
    if (a < 0) { res += holes(s.slice(i), scope); return res; }
    res += holes(s.slice(i, a), scope);
    const tagEnd = s.indexOf('>', a);
    const tag = s.slice(a, tagEnd + 1);
    let depth = 1, j = tagEnd + 1;
    while (depth) {
      const o = s.indexOf('<sc-for', j), c = s.indexOf('</sc-for>', j);
      if (o >= 0 && o < c) { depth++; j = o + 7; } else { depth--; j = c + 9; }
    }
    const body = s.slice(tagEnd + 1, j - 9);
    const list = get(scope, tag.match(/list="\{\{([^}]+)\}\}"/)[1]) || [];
    const as = tag.match(/as="([^"]+)"/)[1];
    for (const item of list) res += render(body, { ...scope, [as]: item });
    i = j;
  }
}
const names = process.argv.slice(2).length ? process.argv.slice(2).map(n => n.endsWith('.dc.html') ? n : n + '.dc.html') : Object.keys(canvas.boards);
for (const name of names) {
  const b = canvas.boards[name];
  const src = fs.readFileSync(path.join(proj, name), 'utf8');
  const script = src.match(/<script type="text\/x-dc"[^>]*>([\s\S]*?)<\/script>/)[1];
  const vals = new Function('DCLogic', script + '\n;const c=new Component();c.props={};return c.renderVals();')(class { });
  let x = src.match(/<x-dc>([\s\S]*?)<\/x-dc>/)[1];
  x = x.replace(/<helmet>([\s\S]*?)<\/helmet>/, '');
  const helmet = (src.match(/<helmet>([\s\S]*?)<\/helmet>/) || [, ''])[1];
  const html = `<!doctype html><html><head><meta charset="utf-8"><style>${css}</style>${helmet}<style>body{margin:0;background:#000}</style></head><body>${render(x, vals)}</body></html>`;
  const base = name.replace('.dc.html', '');
  const file = path.join(out, base + '.html');
  fs.writeFileSync(file, html);
  const png = path.join(out, base + '.png');
  execFileSync(chrome, ['--headless=new', '--disable-gpu', '--hide-scrollbars', `--window-size=${b.w},${b.h}`, `--screenshot=${png}`, '--virtual-time-budget=4000', 'file:///' + file.replace(/\\/g, '/')], { stdio: 'ignore' });
  console.log('ok', base, b.w + 'x' + b.h);
}
