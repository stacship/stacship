<script setup lang="ts">
import { computed, ref } from "vue";
import { app, attempt, report, useRows, type Item, type List } from "./backend";
import ItemRow from "./ItemRow.vue";
import SharePanel from "./SharePanel.vue";
import type { User } from "./stacship/client.js";

const props = defineProps<{ list: List; user: User }>();
const items = useRows(app.from("items").eq("list_id", props.list.id).order("position").order("id").limit(1000));
const [text, sharing, sorting] = [ref(""), ref(false), ref(false)];

const done = computed(() => items.value?.filter((item) => item.done) ?? []);
const sections = computed(() => {
    const groups: { name: string | null; items: Item[] }[] = [];
    for (const item of items.value ?? []) {
        if (item.done) continue;
        if (groups.at(-1)?.name !== item.section) groups.push({ name: item.section, items: [] });
        groups.at(-1)!.items.push(item);
    }

    return groups;
});

async function add() {
    const added = await attempt(() => app.from("items").insert({ list_id: props.list.id, text: text.value.trim() }));
    if (added) text.value = "";
}

/** The agent works in the backend, and what it changes arrives like everyone else's changes. */
async function sort() {
    sorting.value = true;
    await attempt(async () => {
        const { id } = await app.agents.start("sort_list", { list_id: props.list.id });
        const run = await app.agents.wait(id);
        if (run.status !== "completed") report(new Error(run.error ?? run.status));
    });
    sorting.value = false;
}

async function remove() {
    const isOwner = props.list.owner === props.user.id;
    if (!confirm(isOwner ? `Delete ${props.list.name} for everyone?` : `Leave ${props.list.name}?`)) return;
    await attempt(() =>
        isOwner
            ? app.from("lists").eq("id", props.list.id).delete()
            : app.from("members").eq("list_id", props.list.id).eq("email", props.user.email.toLowerCase()).delete(),
    );
}
</script>

<template>
    <main class="list">
        <header>
            <a class="back" href="#">Lists</a>
            <h1>{{ list.name }}</h1>
            <button type="button" :disabled="sorting || !items?.length" @click="sort">{{ sorting ? "Sorting…" : "Sort" }}</button>
            <button type="button" :aria-expanded="sharing" @click="sharing = !sharing">People</button>
        </header>
        <SharePanel v-if="sharing" :list="list" :user="user" @remove="remove" />
        <form class="line" @submit.prevent="add">
            <input v-model="text" aria-label="New item" placeholder="What do you need?" maxlength="200" pattern=".*\S.*" required />
            <button class="primary">Add</button>
        </form>
        <p v-if="items?.length === 0" class="muted">Nothing on this list yet.</p>
        <section v-for="section in sections" :key="section.name ?? ''">
            <h2 v-if="section.name || sections.length > 1">{{ section.name ?? "Not sorted yet" }}</h2>
            <TransitionGroup tag="ul" name="row"><ItemRow v-for="item in section.items" :key="item.id" :item="item" /></TransitionGroup>
        </section>
        <section v-if="done.length">
            <h2>Done</h2>
            <TransitionGroup tag="ul" name="row"><ItemRow v-for="item in done" :key="item.id" :item="item" /></TransitionGroup>
        </section>
    </main>
</template>
