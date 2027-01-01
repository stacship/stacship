import { onMounted, ref } from 'vue';

export type Theme = 'light' | 'dark' | 'system';

declare global {
    interface Window {
        /** In resources/views/app.html, because it runs before the page shows. */
        showTheme: (theme: Theme) => void;
    }
}

export const themes: { value: Theme; label: string }[] = [
    { value: 'light', label: 'Light' },
    { value: 'dark', label: 'Dark' },
    { value: 'system', label: 'System' },
];

/** Light, dark, or as the computer is set, remembered in this browser. */
export function useTheme() {
    const theme = ref<Theme>('system');

    onMounted(() => {
        const shown = document.documentElement.dataset.theme;
        theme.value = themes.find(({ value }) => value === shown)?.value ?? 'system';
    });

    function choose(value: Theme) {
        theme.value = value;
        window.showTheme(value);
        try {
            localStorage.setItem('stacship.theme', value);
        } catch {
            // Then it lasts until the page is loaded again...
        }
    }

    return { theme, choose };
}
