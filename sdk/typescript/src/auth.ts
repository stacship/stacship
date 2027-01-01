import type { Bodies, CodeSent, DeletedUser, Provider, Session, SessionsEnded, User, Users, WebSignIn } from "./api.js";
import { type CallOptions, type Http, StacShipError, inBrowser, query } from "./http.js";

/** Signing up, in and out, and what people do with their own account. */
export class Auth {
  /** @internal */
  constructor(private readonly http: Http) {}

  /** Who is signed in, as far as this app knows. `load()` asks the server. */
  get user(): User | null {
    return this.http.session()?.user ?? null;
  }

  /** Calls `listener` with who is signed in, now and whenever that changes, also in another tab. Returns how to stop. */
  onChange(listener: (user: User | null) => void): () => void {
    const stop = this.http.onChange(listener);
    listener(this.user);

    return stop;
  }

  /** An access token that still works, to send to a server of your own. `undefined` when nobody is signed in. */
  token(): Promise<string | undefined> {
    return this.http.token();
  }

  /** Send a code to an address. `verify` makes the account. */
  signUp(body: Bodies["signUp"]): Promise<CodeSent> {
    return this.ask("/auth/sign-up", body);
  }
  /** Make the account with the code from the email, and sign in. */
  verify(body: Bodies["verifySignUp"]): Promise<User> {
    return this.begin("/auth/verify", body);
  }
  signIn(body: Bodies["signIn"]): Promise<User> {
    return this.begin("/auth/sign-in", body);
  }
  /** With the ID token that Google's or Apple's own kit gave the app. */
  signInWithToken(body: Bodies["signInWithToken"]): Promise<User> {
    return this.begin("/auth/sign-in/token", body);
  }
  /** Send a code for a new password. The answer is the same if there is no such account. */
  forgotPassword(body: Bodies["forgotPassword"]): Promise<CodeSent> {
    return this.ask("/auth/forgot-password", body);
  }
  /** Set a new password with the code from the email, and sign in. */
  resetPassword(body: Bodies["resetPassword"]): Promise<User> {
    return this.begin("/auth/reset-password", body);
  }

  /**
   * Leave the page to sign in at Google or Apple. The person comes back to `redirect_url`, which has to be one of
   * `redirect_urls` in `[auth]`. Call `finishSignIn` there.
   */
  async signInWith(provider: Provider, redirect_url: string): Promise<void> {
    if (!inBrowser || !globalThis.crypto?.subtle) {
      throw new StacShipError(
        "not_possible_here",
        "This only works on a website with HTTPS, or on localhost.",
        "Open the page with HTTPS. Outside of browsers, use `signInWithToken`.",
      );
    }
    const code_verifier = encode(crypto.getRandomValues(new Uint8Array(32)));
    const hash = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(code_verifier));
    const code_challenge = encode(new Uint8Array(hash));
    const { url } = await this.ask<WebSignIn>("/auth/sign-in/web", { provider, redirect_url, code_challenge });
    sessionStorage.setItem(this.http.nameOf("verifier"), code_verifier);
    location.assign(url);
  }

  /**
   * Call this when the page at `redirect_url` opens. Returns who signed in, or `null` if nobody came back from there.
   * Throws `access_denied` if the person changed their mind.
   */
  async finishSignIn(): Promise<User | null> {
    const body = this.cameBack();

    return body && this.begin("/auth/sign-in/code", body);
  }
  /** Like `finishSignIn`, but adds the account at Google or Apple to the person who is signed in already. */
  async finishAdding(body: { password?: string } = {}): Promise<User | null> {
    const found = this.cameBack();

    return found && this.addProvider({ ...found, ...body });
  }

  private cameBack(): Bodies["signInWithCode"] | null {
    const address = new URL(location.href);
    const [code, error] = [address.searchParams.get("code"), address.searchParams.get("error")];
    const name = this.http.nameOf("verifier");
    const code_verifier = sessionStorage.getItem(name);
    if (!code_verifier || (!code && !error)) return null;
    sessionStorage.removeItem(name);
    const message = address.searchParams.get("error_description") ?? "The sign-in didn't finish.";
    // It works once, so it shouldn't stay in the address...
    for (const used of ["code", "error", "error_description"]) address.searchParams.delete(used);
    history.replaceState(history.state, "", address);
    if (!code) throw new StacShipError(error!, message, "Let the person try again.");

    return { code, code_verifier };
  }

  /** Sign out here, or `everywhere`. Here it works even without a connection, and then throws `no_connection`. */
  async signOut({ everywhere = false }: { everywhere?: boolean } = {}): Promise<void> {
    await this.http.inTurn(async () => {
      const session = this.http.session();
      this.http.save(null);
      if (!session) return;
      const body = { refresh_token: session.refresh_token, everywhere };
      await this.http.send("/auth/sign-out", { method: "POST", body, alone: true, repeat: true });
    });
  }

  /** Ask the server who is signed in, with their current role. */
  load(): Promise<User> {
    return this.keep(this.http.send("/auth/user"));
  }
  /** Ends all other sessions of this person. */
  changePassword(body: Bodies["changePassword"]): Promise<SessionsEnded> {
    return this.http.send("/auth/user/password", { method: "POST", body });
  }
  /** Send a code to the new address. */
  changeEmail(body: Bodies["changeEmail"]): Promise<CodeSent> {
    return this.http.send("/auth/user/email", { method: "POST", body });
  }
  confirmEmail(body: Bodies["confirmEmail"]): Promise<User> {
    return this.keep(this.http.send("/auth/user/email/confirm", { method: "POST", body }));
  }
  /** Add Google or Apple, with an ID token. On a website, use `signInWith` and `finishAdding`. */
  addProvider(body: Bodies["addProvider"]): Promise<User> {
    return this.keep(this.http.send("/auth/user/providers", { method: "POST", body }));
  }
  removeProvider(provider: Provider, body: Bodies["removeProvider"] = {}): Promise<User> {
    return this.keep(this.http.send(`/auth/user/providers/${provider}`, { method: "DELETE", body }));
  }
  /** Delete the account, with the rows that point to it with `ON DELETE CASCADE`. */
  async deleteAccount(body: Bodies["deleteAccount"] = {}): Promise<void> {
    await this.http.send("/auth/user", { method: "DELETE", body });
    this.http.save(null);
  }

  private ask<T>(path: string, body: object): Promise<T> {
    return this.http.send(path, { method: "POST", body, alone: true });
  }
  private async begin(path: string, body: object): Promise<User> {
    const session = await this.ask<Session>(path, body);
    this.http.save(session);

    return session.user;
  }
  private async keep(asked: Promise<User>): Promise<User> {
    const user = await asked;
    this.http.saveUser(user);

    return user;
  }
}

function encode(bytes: Uint8Array): string {
  return btoa(String.fromCharCode(...bytes)).replace(/[+/=]/g, (sign) => ({ "+": "-", "/": "_" })[sign] ?? "");
}

/** Everyone who has an account in the app. Only for a secret key with the scope `auth:users`. */
export class People {
  /** @internal */
  constructor(private readonly http: Http) {}

  /** The newest first. `search` finds a part of the address or an ID, `email` only the whole address. */
  list(filter: { search?: string; email?: string; limit?: number; offset?: number } & CallOptions = {}): Promise<Users> {
    const { signal, ...rest } = filter;

    return this.http.send(`/auth/users${query(rest)}`, { signal });
  }
  get(id: string): Promise<User> {
    return this.http.send(`/auth/users/${encodeURIComponent(id)}`);
  }
  /** No email is sent. Without a password, they choose one with `forgotPassword`. */
  create(body: Bodies["createUser"]): Promise<User> {
    return this.http.send("/auth/users", { method: "POST", body });
  }
  update(id: string, body: Bodies["updateUser"]): Promise<User> {
    return this.http.send(`/auth/users/${encodeURIComponent(id)}`, { method: "PATCH", body });
  }
  delete(id: string): Promise<DeletedUser> {
    return this.http.send(`/auth/users/${encodeURIComponent(id)}`, { method: "DELETE" });
  }
}
