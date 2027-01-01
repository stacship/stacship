import type { Directive } from 'vue';

/**
 * Lets something rise into view the first time someone scrolls to it. The movement is in app.css.
 *
 * - `v-reveal` moves the element, `v-reveal.rows` each of its children as they come into view.
 * - `v-reveal.parts` plays every `data-part` inside, one after the other, once the element is there.
 *
 * With `false` it stays as it is, for what has to be complete when printed.
 *
 * Until then it's only transparent, so links, search and screen readers find it where it will be.
 */
const between = 70;
const isCalm = () => matchMedia('(prefers-reduced-motion: reduce)').matches;

let observer: IntersectionObserver | undefined;

function show(entries: IntersectionObserverEntry[]) {
    let together = 0;
    for (const { target, isIntersecting, boundingClientRect } of entries) {
        const isAbove = !isIntersecting && boundingClientRect.top < 0;
        if (!isIntersecting && !isAbove) continue;
        observer?.unobserve(target);

        const element = target as HTMLElement;
        const name = element.dataset.parts ? 'parts' : 'reveal';
        if (isAbove) {
            // Someone came back to the middle of the page, so there is nothing to watch...
            delete element.dataset[name];
            continue;
        }
        if (name === 'reveal') element.style.setProperty('--wait', `${Math.min(together++, 8) * between}ms`);
        element.dataset[name] = 'in';
    }
}

function watched(element: HTMLElement, rows?: boolean) {
    return rows ? ([...element.children] as HTMLElement[]) : [element];
}

export const vReveal: Directive<HTMLElement, boolean | undefined, 'rows' | 'parts'> = {
    mounted(element, { modifiers, value }) {
        if (isCalm() || value === false) return;
        observer ??= new IntersectionObserver(show, { rootMargin: '0px 0px -10% 0px' });

        if (modifiers.parts) {
            [...element.querySelectorAll<HTMLElement>('[data-part]')].forEach((part, index) => {
                if (!part.style.getPropertyValue('--wait')) part.style.setProperty('--wait', `${index * 110}ms`);
            });
            element.dataset.parts = 'wait';
            observer.observe(element);
            return;
        }
        for (const target of watched(element, modifiers.rows)) {
            target.dataset.reveal = 'wait';
            observer.observe(target);
        }
    },
    beforeUnmount(element, { modifiers }) {
        for (const target of watched(element, modifiers.rows)) observer?.unobserve(target);
    },
};
