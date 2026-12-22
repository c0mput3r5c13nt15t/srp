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

    // The browser refuses the file if its content is not exactly this release.
    // To update: change the version, then set `integrity` to
    // "sha384-" + (openssl dgst -sha384 -binary mermaid.min.js | base64 -w0).
    const script = document.createElement("script");
    script.src = "https://cdn.jsdelivr.net/npm/mermaid@11.17.2/dist/mermaid.min.js";
    script.integrity = "sha384-EOXBFmc3gx5mb+vn0vPvvGqACToJD24hhacX5Yx+8NUUQrHIle/Qi5Bg9o3zKwW2";
    script.crossOrigin = "anonymous";
    script.onload = () => {
        const mermaid = globalThis.mermaid;
        mermaid.initialize({ startOnLoad: false, theme: dark ? "dark" : "default" });
        mermaid.run({ querySelector: "div.mermaid" })
            .catch((e) => console.error("mermaid", e));
    };
    script.onerror = () => console.error("mermaid: cannot load", script.src);
    document.head.append(script);
})();
