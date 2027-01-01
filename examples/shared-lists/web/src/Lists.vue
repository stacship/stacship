<script setup lang="ts">
import { computed, onUnmounted, ref } from "vue";
import { app, attempt, useRows } from "./backend";
import ListPage from "./ListPage.vue";
import type { User } from "./stacship/client.js";

const props = defineProps<{ user: User }>();
const lists = useRows(app.from("lists").order("created_at"));
const name = ref("");

// The address says which list is open, so that going back and reloading work.
const hash = ref(location.hash);
const read = () => (hash.value = location.hash);
addEventListener("hashchange", read);
onUnmounted(() => removeEventListener("hashchange", read));
const open = computed(() => lists.value?.find((list) => `#${list.id}` === hash.value));

async function add() {
    await attempt(async () => {
        const { id } = await app.from("lists").insert({ name: name.value.trim() }, ["id"]);
        name.value = "";
        location.hash = id;
    });
}
</script>

<template>
    <div class="screen" :class="{ 'has-list': open }">
        <nav aria-label="Lists">
            <p class="brand"><span class="tile" aria-hidden="true">✓</span> Shared lists</p>
            <ul>
                <li v-for="list in lists" :key="list.id">
                    <a :href="`#${list.id}`" :aria-current="list === open ? 'page' : undefined">
                        <span class="name">{{ list.name }}</span>
                        <span v-if="list.owner !== props.user.id" class="muted">Shared with you</span>
                    </a>
                </li>
            </ul>
            <p v-if="lists?.length === 0" class="muted">No lists yet. Name your first one, such as Groceries.</p>
            <form class="line" @submit.prevent="add">
                <input v-model="name" aria-label="Name of a new list" placeholder="New list" maxlength="100" pattern=".*\S.*" required />
                <button>Add</button>
            </form>
            <footer>
                <span class="muted">{{ props.user.email }}</span>
                <button type="button" class="quiet" @click="attempt(() => app.auth.signOut())">Sign out</button>
            </footer>
        </nav>
        <ListPage v-if="open" :key="open.id" :list="open" :user="props.user" />
        <main v-else-if="lists?.length || hash.length > 1" class="empty muted">
            {{ hash.length > 1 ? "This list isn't there, or isn't shared with you any more." : "Choose a list." }}
        </main>
    </div>
</template>
