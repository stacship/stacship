import { onUnmounted, ref, shallowRef, type Ref } from "vue";
import { createClient, StacShipError, type Query, type TableTypes, type User } from "./stacship/client.js";
import type { Tables } from "./stacship/tables";

export type List = Tables["lists"]["Row"];
export type Item = Tables["items"]["Row"];
export type Member = Tables["members"]["Row"];

export const app = createClient<Tables>({
    url: import.meta.env.STACSHIP_URL,
    key: import.meta.env.STACSHIP_PUBLIC_KEY,
});

/** Who is signed in. `undefined` until that's known, and `null` for nobody. */
export const user = shallowRef<User | null>();
app.auth.onChange((now) => (user.value = now));

/** The rows of a query, now and after each change, while the component is there. `undefined` until they have come. */
export function useRows<Types extends TableTypes, Row>(query: Query<Types, Row>): Readonly<Ref<Row[] | undefined>> {
    const rows = shallowRef<Row[]>();
    onUnmounted(app.live.rows(query, (found) => (rows.value = found), report));

    return rows;
}

/** What went wrong last, for the person who uses the app. */
export const problem = ref("");

export function report(error: unknown) {
    problem.value = error instanceof StacShipError ? error.message : "Something went wrong. Please try again.";
    if (!(error instanceof StacShipError)) console.error(error);
}

/** Do something, and tell the person when it fails. */
export async function attempt(action: () => Promise<unknown>): Promise<boolean> {
    problem.value = "";
    try {
        await action();
        return true;
    } catch (error) {
        report(error);
        return false;
    }
}
