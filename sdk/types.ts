// Writes the types that the SDKs need of the API, from `app/openapi.json`. With `--check` it only says if they're old.
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

type Schema = Record<string, any>;
const root = join(import.meta.dir, "..");
const api = JSON.parse(readFileSync(join(root, "app/openapi.json"), "utf8"));
const schemas: Record<string, Schema> = api.components.schemas;

/** What the SDKs use. The schemas that these mention come along. */
const NAMES = [
  "ErrorCode", "Error", "Session", "CodeSent", "SessionsEnded", "DeletedUser", "WebSignIn", "Users", "Rows", "Changes",
  "Upload", "Files", "DeletedFile", "NewRun", "Runs", "RunDetails", "RunEvents", "ApprovalDecision", "NewJob", "Jobs",
  "JobDetails", "ClaimJobs", "ClaimedJobs", "JobReport", "JobLease", "ReportedJob", "LiveQueries", "LiveRows", "LiveRow",
  "LiveGone", "LiveRun", "LiveJob",
];
/** Operations whose body has no schema of its own. */
const BODIES = [
  "signUp", "verifySignUp", "signIn", "signInWithToken", "signInWithCode", "startWebSignIn", "refreshSession", "signOut",
  "forgotPassword", "resetPassword", "deleteAccount", "changePassword", "changeEmail", "confirmEmail", "addProvider",
  "removeProvider", "createUser", "updateUser",
];
/** Every browser has a `File` and an `Error` of its own. */
const OTHER_NAMES: Record<string, string> = { File: "StoredFile", Error: "ApiError" };

const named = (name: string) => OTHER_NAMES[name] ?? name;
const found = new Set<string>();
const waiting = [...NAMES];

function about(schema: Schema, indent: string): string {
  return schema.description ? `${indent}/** ${schema.description.replaceAll("*/", "*\\/")} */\n` : "";
}

function type(schema: Schema, indent = ""): string {
  if (schema.$ref) {
    const name = schema.$ref.split("/").pop()!;
    waiting.push(name);
    return named(name);
  }
  if (schema.enum) return schema.enum.map((value: unknown) => JSON.stringify(value)).join(" | ");
  const options = schema.oneOf ?? schema.anyOf;
  if (options) return options.map((option: Schema) => type(option, indent)).join(" | ");
  const kinds: string[] = [schema.type ?? []].flat();
  if (kinds.length === 0) return "unknown";

  return kinds.map((kind) => {
    switch (kind) {
      case "integer":
      case "number":
        return "number";
      case "array": {
        const item = type(schema.items ?? {}, indent);
        return item.includes(" | ") ? `(${item})[]` : `${item}[]`;
      }
      case "object":
        return object(schema, indent);
      case "string":
      case "boolean":
      case "null":
        return kind;
      default:
        throw new Error(`There is no type for ${JSON.stringify(schema)}`);
    }
  }).join(" | ");
}

function object(schema: Schema, indent: string): string {
  const fields = Object.entries<Schema>(schema.properties ?? {}).map(([name, field]) => {
    const mark = schema.required?.includes(name) ? "" : "?";
    return `${about(field, `${indent}  `)}${indent}  ${JSON.stringify(name).slice(1, -1)}${mark}: ${type(field, `${indent}  `)};\n`;
  });
  if (fields.length > 0) return `{\n${fields.join("")}${indent}}`;
  const rest = schema.additionalProperties;

  return `Record<string, ${rest && rest !== true ? type(rest, indent) : "unknown"}>`;
}

const operations = Object.values<Schema>(api.paths).flatMap((path) => Object.values<Schema>(path));
let bodies = "";
for (const name of BODIES) {
  const schema = operations.find((operation) => operation.operationId === name)?.requestBody?.content["application/json"].schema;
  if (!schema) throw new Error(`The operation ${name} has no body in openapi.json`);
  bodies += `  ${name}: ${type(schema, "  ")};\n`;
}
let text = "";
for (let name = waiting.shift(); name; name = waiting.shift()) {
  if (found.has(name)) continue;
  found.add(name);
  text += `\n${about(schemas[name]!, "")}export type ${named(name)} = ${type(schemas[name]!)};\n`;
}
text = `// Written by \`scripts/sdk-build.sh\` from \`app/openapi.json\`. Don't edit this file.\n${text}
/** What requests take, by the name of the operation. */
export type Bodies = {\n${bodies}};\n`;

/** What an app in Dart gets to see. The rest is only between the SDK and the server. */
const DART_NAMES = [
  "ErrorCode", "CodeSent", "SessionsEnded", "DeletedUser", "Users", "Files", "DeletedFile", "Runs", "RunDetails", "RunEvents",
  "Jobs", "JobDetails", "JobToDo", "LiveRun", "LiveJob",
];
/** `Provider` is the name of a well-known package. */
const DART_OTHER_NAMES: Record<string, string> = { File: "StoredFile", Provider: "SignInProvider" };
/** Objects inside of others, by the name of their field. */
const DART_INNER: Record<string, string> = { started_by: "JobStarter" };
/** What the SDK itself finds out, before or instead of an answer. */
const DART_OWN_CODES = ["no_connection", "server_error", "signed_out", "secret_key_in_app", "cancelled"];

const camel = (name: string) => name.replace(/_(\w)/g, (_, letter: string) => letter.toUpperCase());
const dartAbout = (text: string | undefined, indent: string) => (text ? `${indent}/// ${text}\n` : "");
const dartFound = new Set<string>();
const dartWaiting: [string, Schema][] = DART_NAMES.map((name) => [name, schemas[name]!]);

/** A type, and what reads it from `from`. */
function dartType(schema: Schema, field: string): { name: string; read: (from: string) => string; canBeNull: boolean } {
  if (schema.$ref) {
    const name = schema.$ref.split("/").pop()!;
    const target = schemas[name]!;
    if (!target.enum && !target.properties) return dartType(target, field);
    dartWaiting.push([name, target]);
    const own = DART_OTHER_NAMES[name] ?? name;
    return { name: own, read: (from) => `${own}(${from} as ${target.enum ? "String" : "Map<String, dynamic>"})`, canBeNull: false };
  }
  const options: Schema[] | undefined = schema.oneOf ?? schema.anyOf;
  const kinds: string[] = options ? [] : [schema.type ?? []].flat();
  const canBeNull = kinds.includes("null") || (schema.enum ?? []).includes(null) || !!options?.some((option) => option.type === "null");
  const real = options?.filter((option) => option.type !== "null") ?? [];
  if (options && real.length === 1) return { ...dartType(real[0]!, field), canBeNull };
  const [kind, ...others] = kinds.filter((kind) => kind !== "null");
  const plain = (name: string) => ({ name, read: (from: string) => `${from} as ${name}`, canBeNull });
  if (!kind || others.length > 0) return { name: "Object?", read: (from) => from, canBeNull: false };
  if (kind === "string" && schema.format === "date-time") return { name: "DateTime", read: (from) => `DateTime.parse(${from} as String)`, canBeNull };
  if (kind === "object" && schema.properties) {
    const name = DART_INNER[field];
    if (!name) throw new Error(`The object in ${field} needs a name for Dart`);
    dartWaiting.push([name, schema]);
    return { name, read: (from) => `${name}(${from} as Map<String, dynamic>)`, canBeNull };
  }
  if (kind === "array") {
    const item = dartType(schema.items ?? {}, field);
    return { name: `List<${item.name}>`, read: (from) => `[for (final item in ${from} as List) ${item.read("item")}]`, canBeNull };
  }

  return plain({ string: "String", boolean: "bool", integer: "int", number: "num", object: "Map<String, dynamic>" }[kind]!);
}

function dartClass(name: string, schema: Schema): string {
  const own = DART_OTHER_NAMES[name] ?? name;
  if (schema.enum) {
    const values: string[] = [...schema.enum, ...(name === "ErrorCode" ? DART_OWN_CODES : [])];
    const fields = [...new Set(values)].map((value) => `  static const ${camel(value)} = ${own}('${value}');\n`);
    return `${dartAbout(schema.description, "")}extension type const ${own}(String value) implements String {\n${fields.join("")}}\n`;
  }
  const fields = Object.entries<Schema>(schema.properties).map(([field, inner]) => {
    const { name: type, read, canBeNull } = dartType(inner, field);
    const from = `json['${field}']`;
    const isOptional = type !== "Object?" && (canBeNull || !schema.required?.includes(field));
    const isPlain = read(from) === `${from} as ${type}`;
    const value = !isOptional ? read(from) : isPlain ? `${read(from)}?` : `${from} == null ? null : ${read(from)}`;
    const values = inner.enum?.filter((one: unknown) => one !== null).map((one: string) => `\`${one}\``).join(", ");
    const text = [inner.description, values && `One of ${values}.`].filter(Boolean).join(" ");
    return `${dartAbout(text, "  ")}  ${type}${isOptional ? "?" : ""} get ${camel(field)} => ${value};\n`;
  });

  return `${dartAbout(schema.description, "")}extension type const ${own}(Map<String, dynamic> json) {\n${fields.join("")}}\n`;
}

let dart = "";
for (let next = dartWaiting.shift(); next; next = dartWaiting.shift()) {
  if (dartFound.has(next[0])) continue;
  dartFound.add(next[0]);
  dart += `\n${dartClass(...next)}`;
}
// As the command adds it to an app. In this repository, `scripts/sdk-build.sh` writes it.
dart = `// Written by \`stacship sdk\`. Don't edit this file, because the next \`stacship sdk\` replaces it. StacShip's SDK has the MIT license.
// dart format off
// ignore_for_file: type=lint
${dart}`;

let isOld = false;
for (const [name, written] of [["sdk/typescript/src/api.ts", text], ["sdk/dart/lib/api.dart", dart]] as const) {
  const path = join(root, name);
  if (!process.argv.includes("--check")) writeFileSync(path, written);
  else if (!existsSync(path) || readFileSync(path, "utf8") !== written) {
    console.error(`${name} doesn't match app/openapi.json. Run scripts/sdk-build.sh.`);
    isOld = true;
  }
}
process.exit(isOld ? 1 : 0);
