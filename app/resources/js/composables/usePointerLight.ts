import { onBeforeUnmount, onMounted, type Ref } from 'vue';

/**
 * A light that follows the mouse over a page. It shows the dots behind the text (`light`), and the
 * edges of everything with `data-glow`. Nothing runs while the mouse rests, or on a touch screen.
 */
export function usePointerLight(page: Ref<HTMLElement | null>, light: Ref<HTMLElement | null>) {
    let target = { x: 0, y: 0 };
    let now: { x: number; y: number } | undefined;
    let frame = 0;

    function draw() {
        frame = 0;
        if (!page.value || !light.value || !now) return;
        now.x += (target.x - now.x) * 0.2;
        now.y += (target.y - now.y) * 0.2;

        // All reading before any writing, so that the browser lays out the page only once...
        const box = page.value.getBoundingClientRect();
        const edges = [...page.value.querySelectorAll<HTMLElement>('[data-glow]')]
            .map((element) => ({ element, rect: element.getBoundingClientRect() }))
            .filter(({ rect }) => rect.bottom > 0 && rect.top < innerHeight);

        const x = now.x - box.left;
        const y = now.y - box.top;
        light.value.style.setProperty('--x', `${x}px`);
        light.value.style.setProperty('--y', `${y}px`);
        for (const { element, rect } of edges) {
            element.style.setProperty('--x', `${now.x - rect.left}px`);
            element.style.setProperty('--y', `${now.y - rect.top}px`);
        }
        if (Math.abs(target.x - now.x) + Math.abs(target.y - now.y) > 0.5) frame = requestAnimationFrame(draw);
    }

    function move(event: PointerEvent) {
        if (event.pointerType !== 'mouse') return;
        target = { x: event.clientX, y: event.clientY };
        now ??= { ...target };
        if (page.value) page.value.dataset.lit = '';
        frame ||= requestAnimationFrame(draw);
    }

    function leave() {
        if (page.value) delete page.value.dataset.lit;
        now = undefined;
    }

    onMounted(() => {
        if (matchMedia('(prefers-reduced-motion: reduce)').matches) return;
        addEventListener('pointermove', move, { passive: true });
        document.documentElement.addEventListener('pointerleave', leave);
    });
    onBeforeUnmount(() => {
        removeEventListener('pointermove', move);
        document.documentElement.removeEventListener('pointerleave', leave);
        cancelAnimationFrame(frame);
    });
}
