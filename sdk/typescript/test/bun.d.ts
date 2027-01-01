// What the tests use of Bun. Only so that `tsc` can check how they use the SDK, without another package.
type Handlers = Record<string, (...given: any[]) => unknown>;
type Socket = { write(data: string | Uint8Array): void; end(): void; terminate(): void; stop(now: boolean): void; port: number };
declare const Bun: {
  sleep(ms: number): Promise<void>;
  inspect(value: unknown, options?: object): string;
  serve(options: { port: number; fetch(request: Request): Promise<Response> }): Socket;
  listen(options: { hostname: string; port: number; socket: Handlers }): Socket;
  connect(options: { hostname: string; port: number; socket: Handlers }): Promise<Socket>;
  CryptoHasher: any;
  spawn(command: string[], options?: object): { pid: number; exited: Promise<number>; kill(): void };
  spawnSync(command: string[]): { stdout: Uint8Array };
};
declare module "bun:test" {
  export const expect: any;
  export const spyOn: any;
  export const test: ((name: string, work: () => unknown, ms?: number) => void) & Record<"serial" | "concurrent", (name: string, work: () => unknown, ms?: number) => void>;
  export function beforeAll(work: () => unknown, ms?: number): void;
  export function afterAll(work: () => unknown): void;
  export function afterEach(work: () => unknown): void;
}
declare module "node:fs" {
  export function readFileSync(path: string, encoding: "utf8"): string;
}
declare const process: { env: Record<string, string | undefined>; kill(pid: number): void; exit(code: number): never };
declare const Buffer: { from(data: string | ArrayBuffer | Uint8Array): Uint8Array<ArrayBuffer> & { toString(encoding?: string): string } };
type Buffer = Uint8Array;
