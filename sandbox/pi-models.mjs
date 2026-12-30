// Prints crates/ether-model-hosts/src/pi_models.json: what the pinned Pi knows of the
// models that Ether offers (thinking, prices, limits, request settings).
// Usage: node sandbox/pi-models.mjs <the pi-ai package folder>
// The sandbox image workflow runs it in the image and compares the file, so
// a new Pi version cannot leave the file behind.
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const root = resolve(process.argv[2]);
const { getBuiltinModels } = await import(pathToFileURL(join(root, "dist/providers/all.js")).href);
const lines = [];
for (const provider of ["anthropic", "azure", "github-copilot", "openai"]) {
  for (const m of getBuiltinModels(provider)) {
    // Not `allowedFallbackModels`: another model would answer, at another
    // price, than the one the person chose.
    const { allowedFallbackModels: _, ...compat } = m.compat ?? {};
    // Ether calls Azure OpenAI with Pi's `openai-responses`, at the v1 API. It
    // sends what Pi's own Azure API sends when strict mode is not off.
    if (m.api === "azure-openai-responses") {
      m.api = "openai-responses";
      compat.supportsStrictMode ??= true;
    }
    const { api, reasoning, thinkingLevelMap, input, inputLimits, cost, contextWindow, maxTokens } = m;
    const spec = { api, reasoning, thinkingLevelMap, input, inputLimits, cost, contextWindow, maxTokens, compat };
    lines.push([`${provider}/${m.id}`, JSON.stringify(spec)]);
  }
}
lines.sort((a, b) => (a[0] < b[0] ? -1 : 1));
process.stdout.write(`{\n${lines.map(([k, v]) => `${JSON.stringify(k)}: ${v}`).join(",\n")}\n}\n`);
