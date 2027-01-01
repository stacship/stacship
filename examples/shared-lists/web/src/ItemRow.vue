<script setup lang="ts">
import { ref, watchEffect } from "vue";
import { app, attempt, type Item } from "./backend";

const props = defineProps<{ item: Item }>();
const photos = app.files("photos");
const row = () => app.from("items").eq("id", props.item.id);
const [address, progress] = [ref<string>(), ref<number>()];

watchEffect(async () => {
    const { photo } = props.item;
    if (!photo) return void (address.value = undefined);
    // Someone else may have deleted it a moment ago...
    const found = await photos.url(photo).catch(() => undefined);
    if (photo === props.item.photo) address.value = found;
});

async function check(event: Event) {
    const box = event.target as HTMLInputElement;
    if (!(await attempt(() => row().update({ done: box.checked })))) box.checked = props.item.done;
}

async function addPhoto(event: Event) {
    const input = event.target as HTMLInputElement;
    const file = input.files?.[0];
    input.value = "";
    if (!file) return;
    // The path starts with the list, and policies let everyone on it see the photo...
    const path = `${props.item.list_id}/${crypto.randomUUID()}`;
    await attempt(async () => {
        await photos.upload(path, file, { onProgress: (share) => (progress.value = share) });
        await row().update({ photo: path });
    });
    progress.value = undefined;
}
</script>

<template>
    <li class="item">
        <label class="check">
            <input type="checkbox" :checked="item.done" @change="check" />
            <span :class="{ done: item.done }">{{ item.text }}</span>
        </label>
        <progress v-if="progress !== undefined" :value="progress" aria-label="Uploading the photo" />
        <a v-if="address" :href="address" target="_blank" rel="noreferrer"><img :src="address" :alt="`Photo of ${item.text}`" /></a>
        <label class="quiet file">
            Photo
            <input type="file" accept="image/*" :aria-label="`Photo of ${item.text}`" @change="addPhoto" />
        </label>
        <button type="button" class="quiet" :aria-label="`Delete ${item.text}`" @click="attempt(() => row().delete())">Delete</button>
    </li>
</template>
