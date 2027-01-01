/** For `.ts` files that import components, such as those in components/ui. */
declare module '*.vue' {
    import type { DefineComponent } from 'vue';

    const component: DefineComponent;
    export default component;
}
