import { onBeforeMount, ref } from 'vue';

const name = 'stacship.closed-groups';

/** Which groups of the sidebar someone closed, remembered in their browser. */
export function useClosedGroups() {
    const closed = ref<string[]>([]);

    onBeforeMount(() => {
        try {
            const saved: unknown = JSON.parse(localStorage.getItem(name) ?? '[]');
            closed.value = Array.isArray(saved) ? saved.filter((label) => typeof label === 'string') : [];
        } catch {
            // Without storage, or with something else in it, every group is open...
        }
    });

    function toggle(label: string) {
        closed.value = closed.value.includes(label)
            ? closed.value.filter((other) => other !== label)
            : [...closed.value, label];
        try {
            localStorage.setItem(name, JSON.stringify(closed.value));
        } catch {
            // Then it lasts until the next page...
        }
    }

    return { closed, toggle };
}
