// Takes the code of an app out of the guides for coding agents, so that compilers can check it. The folder is a
// project's, where `stacship init` wrote the guides and `stacship sdk` the SDKs.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const folder = process.argv[2]!;
const guides = ["SKILL", "sdk", "live-updates", "background-work", "writing-agents"];

/** What the examples use without saying where it's from. */
const GLOBALS = `import { createClient as create, type Client } from "./stacship/client.js";
import type { Tables as All } from "./stacship/tables";
declare global {
  type Tables = All;
  const createClient: typeof create;
  const app: Client<All>, server: Client<All>;
  const url: string, SECRET_KEY: string, JOB_SECRET: string, token: string;
  const id: string, email: string, code: string, password: string, file: File, order: { id: number };
  function show(value: unknown): void;
  function render(input: unknown, signal: AbortSignal): Promise<unknown>;
  function sendInvoice(job: string, input: unknown): Promise<string>;
}
`;
const DART = `import 'stacship/stacship.dart';
import 'stacship/tables.dart';
final app = StacShip(url: '', key: '');
final recipes = app.from(RecipesTable.rows);
Future<void> example(String id, String email, String password, List<int> bytes) async {
`;

const web = join(folder, "web");
const dart = join(folder, "app/lib");
mkdirSync(web, { recursive: true });
mkdirSync(dart, { recursive: true });
writeFileSync(join(web, "globals.d.ts"), GLOBALS);
const options = { target: "ES2023", module: "ESNext", moduleResolution: "bundler", strict: true, noEmit: true, lib: ["ES2023", "DOM", "DOM.Iterable"], types: [] };
writeFileSync(join(web, "tsconfig.json"), JSON.stringify({ compilerOptions: options, include: ["*.ts"] }));

const counts = { ts: 0, dart: 0 };
for (const guide of guides) {
  const text = readFileSync(join(folder, `.claude/skills/stacship/${guide}.md`), "utf8");
  for (const [, language, code] of text.matchAll(/```(ts|dart)\n(.*?)```/gs)) {
    const name = `${guide.toLowerCase().replaceAll("-", "_")}_${counts[language as "ts" | "dart"]++}`;
    if (language === "ts") {
      // Vue isn't there, and only its two functions are needed...
      const vue = `declare function onUnmounted(stop: () => void): void;\ndeclare function shallowRef<T>(): { value: T | undefined };\ndeclare function shallowRef<T>(value: T): { value: T };\n`;
      const isVue = code!.includes('from "vue"');
      writeFileSync(join(web, `${name}.ts`), `${isVue ? vue + code!.replace(/^import .* from "vue";\n/m, "") : code}\nexport {};\n`);
    } else if (!code!.includes("flutter")) {
      const isWhole = code!.includes("import ");
      const store = "\nfinal class SecureStore implements SessionStore {\n  const SecureStore();\n  @override\n  Future<String?> read(String name) async => null;\n  @override\n  Future<void> write(String name, String? value) async {}\n}\n";
      writeFileSync(join(dart, `${name}.dart`), isWhole ? code + store : `${DART}${code}}\n`);
    }
  }
}
if (counts.ts < 10 || counts.dart < 3) throw new Error(`The guides have only ${counts.ts} and ${counts.dart} examples.`);
console.log(`${counts.ts} examples in TypeScript and ${counts.dart} in Dart`);
