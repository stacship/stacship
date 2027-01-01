// Makes the two files of the TypeScript SDK that apps get, from `typescript/src`. With `--check` it only says if they're old.
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

// This file is also in the repository `stacship-js`, which only has the SDK.
const isOurs = existsSync(join(import.meta.dir, "typescript"));
const here = isOurs ? join(import.meta.dir, "typescript") : import.meta.dir;
const work = mkdtempSync(join(tmpdir(), "stacship-sdk-"));

const compiled = Bun.spawnSync(
  ["bun", "--bun", join(here, isOurs ? "../../app" : "", "node_modules/typescript/bin/tsc"), "-p", here, "--outDir", work, "--emitDeclarationOnly"],
  { stdout: "inherit", stderr: "inherit" },
);
if (compiled.exitCode !== 0) process.exit(1);

/** The same words as in the tables that `stacship sdk` writes. */
const HEADER = isOurs
  ? "// Written by `stacship sdk`. Don't edit this file, because the next `stacship sdk` replaces it. StacShip's SDK has the MIT license.\n/* eslint-disable */\n\n"
  : "// Made from src/ by build.ts. Don't edit this file.\n/* eslint-disable */\n\n";

/** What the app can import as a value. Everything else is only a type. */
const VALUES = ["createClient", "StacShipError", "readJob"];

let types = "";
const names: string[] = [];
for (const file of readdirSync(work).sort()) {
  types += readFileSync(join(work, file), "utf8")
    .replace(/^import .*;\n/gm, "")
    .replace(/^export (\{.*\}.*);\n/gm, "")
    .replace(/^\/\/ .*\n/, "")
    .replace(/^export (declare )?(class|function|type|interface|const) (\w+)/gm, (_, _declare, kind, name) => {
      if (names.includes(name)) throw new Error(`Two things are called ${name}`);
      names.push(name);
      return kind === "type" || kind === "interface" ? `${kind} ${name}` : `declare ${kind} ${name}`;
    });
}
rmSync(work, { recursive: true });
for (const value of VALUES) if (!names.includes(value)) throw new Error(`${value} is missing`);
types += `export { ${VALUES.join(", ")} };\nexport type { ${names.filter((name) => !VALUES.includes(name)).join(", ")} };\n`;

const built = await Bun.build({ entrypoints: [join(here, "src/client.ts")], target: "browser", format: "esm" });
const code = HEADER + (await built.outputs[0]!.text()).replace(/^\/\/ (sdk|src)\/.*\n/gm, "");

let isOld = false;
for (const [name, text] of [["client.js", code], ["client.d.ts", HEADER + types]] as const) {
  const path = join(here, "dist", name);
  if (!process.argv.includes("--check")) await Bun.write(path, text);
  else if ((await Bun.file(path).text().catch(() => "")) !== text) {
    console.error(`dist/${name} is old. Run ${isOurs ? "scripts/sdk-build.sh" : "bun run build"}.`);
    isOld = true;
  }
}
const size = Bun.gzipSync(new TextEncoder().encode(await minified())).length;
console.log(`client.js: ${code.length} bytes, ${(size / 1024).toFixed(1)} KB minified and compressed`);
if (size > 12 * 1024) {
  console.error("The SDK has to stay under 12 KB.");
  isOld = true;
}
process.exit(isOld ? 1 : 0);

async function minified(): Promise<string> {
  const small = await Bun.build({ entrypoints: [join(here, "src/client.ts")], target: "browser", format: "esm", minify: true });

  return small.outputs[0]!.text();
}
