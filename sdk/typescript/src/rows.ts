import type { Changes, Rows } from "./api.js";
import type { CallOptions, Http } from "./http.js";

/** What one table has: a row as it's read, what a new one needs, and what can be changed. */
export interface TableTypes {
  Row: object;
  Insert: object;
  Update: object;
}

/** The names of columns. */
export type Column<Row> = keyof Row & string;
/** What a column can be compared with. */
export type Comparable<Value> = Extract<Value, string | number | boolean>;

export interface Page<Row> {
  rows: Row[];
  /** Whether there are rows after these. */
  has_more: boolean;
  /** All rows that match. Only after `count()`. */
  total?: number;
}

type Operator = "eq" | "neq" | "gt" | "gte" | "lt" | "lte" | "like" | "ilike" | "in" | "is";
type Sort = { column: string; down: boolean; nullsFirst: boolean };

const PARAMETERS = ["select", "order", "limit", "offset", "count"];

const quoted = (text: string) => `"${text.replace(/["\\]/g, "\\$&")}"`;
/** Some names mean something else in an address, and some have a comma or a dot. */
const nameOf = (column: string) => (/^\w+$/.test(column) && !PARAMETERS.includes(column) ? column : quoted(column));

/**
 * Rows of a table, narrowed down step by step. Each step returns a new query, so one can be kept and used again.
 * Nothing is sent until it's awaited.
 */
export class Query<Types extends TableTypes, Row = Types["Row"]> implements PromiseLike<Page<Row>> {
  /** @internal */
  readonly sorts: readonly Sort[] = [];
  /** @internal */
  readonly most: number = 100;
  private readonly filters: readonly [string, string][] = [];
  private readonly columns: string | undefined;
  private readonly skipped: number | undefined;
  private readonly counts: true | undefined;
  private readonly hasLimit: boolean = false;
  private readonly options: CallOptions = {};

  /** @internal */
  constructor(
    private readonly http: Http,
    private readonly table: string,
  ) {}

  private with(changes: object): this {
    return Object.assign(Object.create(Object.getPrototypeOf(this)), this, changes);
  }

  private where(column: string, operator: Operator, value: string, not = false): this {
    return this.with({ filters: [...this.filters, [nameOf(column), `${not ? "not." : ""}${operator}.${value}`]] });
  }

  /** Only these columns. All of them without it. */
  select<Name extends Column<Row>>(...columns: Name[]): Query<Types, Pick<Row, Name>> {
    return this.with({ columns: columns.map(nameOf).join(",") }) as never;
  }

  /** Equal. `null` finds the empty ones. */
  eq<Name extends Column<Types["Row"]>>(column: Name, value: Comparable<Types["Row"][Name]> | null): this {
    return value === null ? this.where(column, "is", "null") : this.where(column, "eq", String(value));
  }
  /** Not equal. Empty ones aren't found, except that `null` finds all that aren't empty. */
  neq<Name extends Column<Types["Row"]>>(column: Name, value: Comparable<Types["Row"][Name]> | null): this {
    return value === null ? this.where(column, "is", "null", true) : this.where(column, "neq", String(value));
  }
  gt<Name extends Column<Types["Row"]>>(column: Name, value: Comparable<Types["Row"][Name]>): this {
    return this.where(column, "gt", String(value));
  }
  gte<Name extends Column<Types["Row"]>>(column: Name, value: Comparable<Types["Row"][Name]>): this {
    return this.where(column, "gte", String(value));
  }
  lt<Name extends Column<Types["Row"]>>(column: Name, value: Comparable<Types["Row"][Name]>): this {
    return this.where(column, "lt", String(value));
  }
  lte<Name extends Column<Types["Row"]>>(column: Name, value: Comparable<Types["Row"][Name]>): this {
    return this.where(column, "lte", String(value));
  }
  /** `*` stands for any text, as in `*soup*`. */
  like(column: Column<Types["Row"]>, pattern: string): this {
    return this.where(column, "like", pattern);
  }
  /** Like `like`, but small and capital letters are the same. */
  ilike(column: Column<Types["Row"]>, pattern: string): this {
    return this.where(column, "ilike", pattern);
  }
  /** One of these. */
  in<Name extends Column<Types["Row"]>>(column: Name, values: readonly Comparable<Types["Row"][Name]>[]): this {
    return this.where(column, "in", `(${values.map((value) => quoted(String(value))).join(",")})`);
  }
  /** None of these. */
  notIn<Name extends Column<Types["Row"]>>(column: Name, values: readonly Comparable<Types["Row"][Name]>[]): this {
    return this.where(column, "in", `(${values.map((value) => quoted(String(value))).join(",")})`, true);
  }

  /** Sort by a column. A second call sorts those that are equal. Empty ones are last, or first with `desc`. */
  order(column: Column<Types["Row"]>, direction: "asc" | "desc" = "asc", nulls?: "first" | "last"): this {
    const down = direction === "desc";
    const nullsFirst = nulls ? nulls === "first" : down;

    return this.with({ sorts: [...this.sorts, { column, down, nullsFirst }] });
  }
  /** 100 without it, 1,000 at most. */
  limit(rows: number): this {
    return this.with({ most: rows, hasLimit: true });
  }
  offset(rows: number): this {
    return this.with({ skipped: rows });
  }
  /** Adds `total`. It reads all rows that match, so leave it out if you don't show it. */
  count(): this {
    return this.with({ counts: true });
  }
  /** Stop waiting when this signal says so. */
  signal(signal: AbortSignal): this {
    return this.with({ options: { signal } });
  }

  /** @internal The table with everything after it, as `GET /data/{table}` takes it. */
  address(): string {
    const order = this.sorts.map(
      ({ column, down, nullsFirst }) =>
        `${nameOf(column)}.${down ? "desc" : "asc"}${nullsFirst === down ? "" : nullsFirst ? ".nullsfirst" : ".nullslast"}`,
    );
    const parameters = new URLSearchParams([...this.filters]);
    if (this.columns !== undefined) parameters.set("select", this.columns);
    if (order.length > 0) parameters.set("order", order.join(","));
    if (this.hasLimit) parameters.set("limit", String(this.most));
    if (this.skipped !== undefined) parameters.set("offset", String(this.skipped));
    if (this.counts) parameters.set("count", "true");

    const text = parameters.toString();

    return encodeURIComponent(this.table) + (text && `?${text}`);
  }

  /** Reads the rows. `await` calls it. */
  then<Done = Page<Row>, Failed = never>(
    done?: ((page: Page<Row>) => Done | PromiseLike<Done>) | null,
    failed?: ((reason: unknown) => Failed | PromiseLike<Failed>) | null,
  ): Promise<Done | Failed> {
    const page = this.http
      .send<Rows>(`/data/${this.address()}`, this.options)
      .then(({ data, ...more }) => ({ rows: data as Row[], ...more }));

    return page.then(done, failed);
  }

  /** The first row that matches, or `null`. */
  async first(): Promise<Row | null> {
    return (await this.limit(1)).rows[0] ?? null;
  }

  /**
   * Add a row, or several at once. Returns how many, or with `returning` the rows as they are now. For those, policies
   * have to let the person read them.
   */
  insert(rows: Types["Insert"] | readonly Types["Insert"][]): Promise<number>;
  insert(row: Types["Insert"], returning: "*"): Promise<Types["Row"]>;
  insert<Name extends Column<Types["Row"]>>(row: Types["Insert"], returning: Name[]): Promise<Pick<Types["Row"], Name>>;
  insert(rows: readonly Types["Insert"][], returning: "*"): Promise<Types["Row"][]>;
  insert<Name extends Column<Types["Row"]>>(rows: readonly Types["Insert"][], returning: Name[]): Promise<Pick<Types["Row"], Name>[]>;
  async insert(rows: object, returning?: "*" | string[]): Promise<unknown> {
    const answer = await this.change("POST", rows, returning);
    if (!returning) return answer.affected;

    return Array.isArray(rows) ? answer.data : answer.data?.[0];
  }

  /** Change all rows that match. Needs a filter. Returns how many, or with `returning` the rows as they are now. */
  update(change: Types["Update"]): Promise<number>;
  update(change: Types["Update"], returning: "*"): Promise<Types["Row"][]>;
  update<Name extends Column<Types["Row"]>>(change: Types["Update"], returning: Name[]): Promise<Pick<Types["Row"], Name>[]>;
  async update(change: object, returning?: "*" | string[]): Promise<unknown> {
    const answer = await this.change("PATCH", change, returning);

    return returning ? answer.data : answer.affected;
  }

  /** Delete all rows that match. Needs a filter. Returns how many, or with `returning` the rows as they were. */
  delete(): Promise<number>;
  delete(returning: "*"): Promise<Types["Row"][]>;
  delete<Name extends Column<Types["Row"]>>(returning: Name[]): Promise<Pick<Types["Row"], Name>[]>;
  async delete(returning?: "*" | string[]): Promise<unknown> {
    const answer = await this.change("DELETE", undefined, returning);

    return returning ? answer.data : answer.affected;
  }

  private change(method: string, body: object | undefined, returning?: "*" | string[]): Promise<Changes> {
    const columns = returning && (returning === "*" ? "*" : returning.map(nameOf).join(","));

    return this.http.send(`/data/${this.with({ columns }).address()}`, { method, body, ...this.options });
  }
}

/** @internal How Postgres would sort two rows, for lists that change while they're shown. */
export function compare(a: any, b: any, sorts: readonly Sort[]): number {
  for (const { column, down, nullsFirst } of sorts) {
    const [x, y] = [a[column] ?? null, b[column] ?? null];
    if (x === y) continue;
    if (x === null || y === null) return (x === null) === nullsFirst ? -1 : 1;
    if (x < y || x > y) return x < y === down ? 1 : -1;
  }

  return 0;
}

