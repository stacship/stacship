// Answers instead of Anthropic: sorts by the first letter, forgets the last item and makes one up.
const port = Number(process.argv[2]);

Bun.serve({
    hostname: "127.0.0.1",
    port,
    async fetch(request) {
        const asked = JSON.stringify(await request.json());
        const items = JSON.parse(JSON.parse(`"${asked.match(/\[\{\\"id\\".*?\}\]/)![0]}"`)) as { id: number; text: string }[];
        const known = items.length > 2 ? items.slice(0, -1) : items;
        const sections = [
            { name: "A to M", items: known.filter((item) => item.text.toUpperCase() < "N").map((item) => item.id) },
            { name: "N to Z", items: known.filter((item) => item.text.toUpperCase() >= "N").map((item) => item.id).concat(987654) },
        ].filter((section) => section.items.length > 0);
        await Bun.sleep(800);

        const events = [
            { type: "message_start", message: { id: "m", model: "stand-in", usage: { input_tokens: 120, output_tokens: 1 } } },
            { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } },
            { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: JSON.stringify({ sections }) } },
            { type: "content_block_stop", index: 0 },
            { type: "message_delta", delta: { stop_reason: "end_turn" }, usage: { output_tokens: 60 } },
            { type: "message_stop" },
        ];

        return new Response(events.map((event) => `event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`).join(""), {
            headers: { "Content-Type": "text/event-stream" },
        });
    },
});
