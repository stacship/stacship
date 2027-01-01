<script setup lang="ts">
import { computed, ref } from "vue";
import { app, attempt, useRows, type List } from "./backend";
import type { User } from "./stacship/client.js";

const props = defineProps<{ list: List; user: User }>();
defineEmits<{ remove: [] }>();
const members = useRows(app.from("members").eq("list_id", props.list.id).order("email"));
const isOwner = computed(() => props.list.owner === props.user.id);
const email = ref("");

async function share() {
    const added = await attempt(() => app.from("members").insert({ list_id: props.list.id, email: email.value.trim().toLowerCase() }));
    if (added) email.value = "";
}
</script>

<template>
    <section class="people" aria-label="People">
        <p class="muted">
            {{ isOwner ? "This is your list. Whoever you add sees it as soon as they sign in with that address." : "Someone shared this list with you." }}
        </p>
        <ul>
            <li v-for="member in members" :key="member.email">
                {{ member.email }}
                <button
                    v-if="isOwner"
                    type="button"
                    class="quiet"
                    :aria-label="`Remove ${member.email}`"
                    @click="attempt(() => app.from('members').eq('list_id', list.id).eq('email', member.email).delete())"
                >
                    Remove
                </button>
            </li>
        </ul>
        <form v-if="isOwner" class="line" @submit.prevent="share">
            <input v-model="email" type="email" aria-label="Email of someone to add" placeholder="Email" required />
            <button>Share</button>
        </form>
        <button type="button" class="danger" @click="$emit('remove')">{{ isOwner ? "Delete list" : "Leave list" }}</button>
    </section>
</template>
