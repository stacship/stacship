import type { DeletedFile, Files, StoredFile, Upload } from "./api.js";
import { type CallOptions, type Http, StacShipError, pause, query } from "./http.js";

export interface UploadOptions extends CallOptions {
  /** Such as `image/png`. What the file itself says without it. */
  type?: string;
  /** Replace a file that is there. Without it, that's `already_exists`. */
  replace?: boolean;
  /** Called with a number from 0 to 1. In between only in browsers. */
  onProgress?: (share: number) => void;
}

const TRIES = 3;
/** Addresses are asked for again this long before they end, in milliseconds. */
const EARLY = 60_000;
const MOST_KNOWN = 1000;

/** @internal The addresses that this app has asked for. They're only for the person who asked. */
export class Addresses {
  private readonly known = new Map<string, Promise<StoredFile>>();

  constructor(http: Http) {
    let person = http.session()?.user.id;
    http.onChange((user) => {
      if (user?.id !== person) this.known.clear();
      person = user?.id;
    });
  }

  async get(path: string, ask: () => Promise<StoredFile>): Promise<StoredFile> {
    const file = await this.known.get(path);
    if (file && (!file.url_expires_at || Date.parse(file.url_expires_at) - Date.now() > EARLY)) return file;
    const asked = ask();
    if (this.known.size >= MOST_KNOWN) this.known.clear();
    this.known.set(path, asked);
    asked.catch(() => this.known.delete(path));

    return asked;
  }

  forget(path: string): void {
    this.known.delete(path);
  }
}

/** The files of one bucket. */
export class Bucket {
  /** @internal */
  constructor(
    private readonly http: Http,
    private readonly addresses: Addresses,
    private readonly name: string,
  ) {}

  private at(path = ""): string {
    return ["/storage", ...[this.name, ...(path ? path.split("/") : [])].map(encodeURIComponent)].join("/");
  }

  /** Upload a file. It exists once this returns, all of it or nothing. */
  async upload(path: string, content: Blob | ArrayBuffer | Uint8Array | string, options: UploadOptions = {}): Promise<StoredFile> {
    const { signal, onProgress } = options;
    const file = content instanceof Blob ? content : new Blob([content as BlobPart]);
    const type = options.type ?? (file.type || "application/octet-stream");
    const body = { path, size: file.size, type, replace: options.replace ?? false };
    const upload = await this.http.send<Upload>(this.at(), { method: "POST", body, repeat: true, signal });

    onProgress?.(0);
    for (let turn = 1; ; turn++) {
      const status = await put(upload, file, signal, onProgress).catch(() => 0);
      signal?.throwIfAborted();
      if (status >= 200 && status < 300) break;
      if (turn >= TRIES || (status >= 400 && status < 500)) {
        // Without the address, which lets anyone upload...
        throw new StacShipError(
          status ? "upload_incomplete" : "no_connection",
          status ? `The storage refused the file with ${status}.` : "The file didn't get to the storage.",
          "Check the connection and upload the file again.",
          status,
        );
      }
      await pause(500 * 2 ** turn, signal);
    }
    const stored = await this.http.send<StoredFile>(`/uploads/${upload.id}`, { method: "POST", repeat: true, signal });
    this.addresses.forget(this.at(path));
    onProgress?.(1);

    return stored;
  }

  /** What is known about a file, with an address that works for 10 minutes. */
  get(path: string, options: CallOptions = {}): Promise<StoredFile> {
    return this.http.send(this.at(path), options);
  }

  /** An address of the file for `<img src>` or a link. It's kept and used again until it ends. */
  async url(path: string): Promise<string> {
    const { url } = await this.addresses.get(this.at(path), () => this.get(path));
    if (!url) {
      throw new StacShipError("not_found", "The content of this file is gone.", "Upload it again, with `replace`.", 404);
    }

    return url;
  }

  /** The content of a file. */
  async download(path: string, { signal }: CallOptions = {}): Promise<Blob> {
    const url = await this.url(path);
    try {
      const answer = await fetch(url, signal ? { signal } : {});
      if (answer.ok) return await answer.blob();
    } catch {
      signal?.throwIfAborted();
    }
    this.addresses.forget(this.at(path));

    throw new StacShipError("no_connection", "The file didn't arrive.", "Check the connection and try again.");
  }

  /** In the order of their paths, 100 without `limit`. Send `next` as `after` for the following ones. */
  list(filter: { prefix?: string; after?: string | null; limit?: number } & CallOptions = {}): Promise<Files> {
    const { signal, ...rest } = filter;

    return this.http.send(this.at() + query(rest), { signal });
  }

  async delete(path: string): Promise<DeletedFile> {
    const deleted = await this.http.send<DeletedFile>(this.at(path), { method: "DELETE" });
    this.addresses.forget(this.at(path));

    return deleted;
  }
}

/** Returns the status of the storage's answer. */
async function put(upload: Upload, file: Blob, signal?: AbortSignal, onProgress?: (share: number) => void): Promise<number> {
  const headers = Object.entries(upload.headers).filter(([name]) => !["host", "content-length"].includes(name.toLowerCase()));
  if (!onProgress || typeof XMLHttpRequest === "undefined") {
    const answer = await fetch(upload.url, { method: upload.method, headers, body: file, signal: signal ?? null });
    return answer.status;
  }

  // `fetch` can't tell how far it is...
  return new Promise((done, fail) => {
    const request = new XMLHttpRequest();
    const stop = () => request.abort();
    request.upload.onprogress = ({ loaded, total }) => onProgress(total ? Math.min(loaded / total, 0.99) : 0);
    request.onload = () => done(request.status);
    request.onerror = request.onabort = fail;
    request.onloadend = () => signal?.removeEventListener("abort", stop);
    request.open(upload.method, upload.url);
    for (const [name, value] of headers) request.setRequestHeader(name, value);
    signal?.addEventListener("abort", stop, { once: true });
    request.send(file);
  });
}
