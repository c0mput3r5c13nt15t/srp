// Render ```mermaid code blocks (arc42 chapter 5) as diagrams.
// mdBook outputs them as <pre><code class="language-mermaid">.
(function () {
    const blocks = document.querySelectorAll("code.language-mermaid");
    if (blocks.length === 0) {
        return;
    }
    for (const code of blocks) {
        const div = document.createElement("div");
        div.className = "mermaid";
        div.textContent = code.textContent;
        code.parentElement.replaceWith(div);
    }
    const dark = ["coal", "navy", "ayu"].some((t) =>
        document.documentElement.classList.contains(t));
    import("https://cdn.jsdelivr.net/npm/mermaid@11/dist/mermaid.esm.min.mjs")
        .then(({ default: mermaid }) => {
            mermaid.initialize({ startOnLoad: false, theme: dark ? "dark" : "default" });
            return mermaid.run({ querySelector: "div.mermaid" });
        })
        .catch((e) => console.error("mermaid", e));
})();
