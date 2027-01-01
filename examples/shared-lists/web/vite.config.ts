import vue from "@vitejs/plugin-vue";
import { defineConfig } from "vite";

export default defineConfig({
    plugins: [vue()],
    // `stacship keys create` writes the address and the public key to ../.env. A secret key there stays out of the website.
    envDir: "..",
    envPrefix: ["STACSHIP_URL", "STACSHIP_PUBLIC_"],
});
