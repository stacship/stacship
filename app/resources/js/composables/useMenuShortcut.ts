import { onBeforeUnmount, onMounted, ref } from 'vue';

/** Call `toggle` on ⌘K, or on Ctrl+K without a Mac. Returns how to write the shortcut here. */
export function useMenuShortcut(toggle: () => void) {
    const label = ref('');
    let isMac = false;

    function press(event: KeyboardEvent) {
        // On a Mac, Ctrl+K deletes to the end of the line in a text field...
        const hasModifier = isMac ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey;
        if (event.key.toLowerCase() !== 'k' || !hasModifier || event.shiftKey || event.altKey) {
            return;
        }
        event.preventDefault();
        // The menu would open behind a dialog, where nobody can reach it...
        if (!event.repeat && !document.querySelector('dialog[open]')) {
            toggle();
        }
    }

    onMounted(() => {
        isMac = /Mac|iPhone|iPad/.test(navigator.platform);
        label.value = isMac ? '⌘K' : 'Ctrl K';
        window.addEventListener('keydown', press);
    });
    onBeforeUnmount(() => window.removeEventListener('keydown', press));

    return label;
}
