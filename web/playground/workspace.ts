// Shared, static navigation. Relative URLs also work when Pages hosts the app below a prefix.
export const featuredStudy = "buck-converter";
export const optimizePath = `optimize/${featuredStudy}/`;
export const rcDemoPath = "optimize/rc-timing/";

export function navigation(active: string, root: string) {
  const links = [
    ["Simulate", "", "M2 12h4l3-8 5 16 3-8h5"],
    ["Optimize", optimizePath, "M3 19V9h3v10zm7 0V4h3v15zm7 0v-7h3v7z"],
    ["Labs", "labs/", "M9 3h6M10 3v6L4 19q-1 2 2 2h12q3 0 2-2L14 9V3M8 14h8"],
    ["Explore", "gallery/", "M3 3h7v7H3zM14 3h7v7h-7zM3 14h7v7H3zM14 14h7v7h-7z"],
  ];
  const demo = active === "Simulate"
    ? `<a class="rc-demo" href="${root}${rcDemoPath}">Try 1,000 RC simulations <span aria-hidden="true">→</span></a>`
    : "";
  return `<nav class="workspace" aria-label="FastSpice workspace">
    <a class="wordmark" href="${root}" aria-label="FastSpice home"><img src="${root}icon.svg" width="29" height="29" alt=""><span>FastSpice</span></a>
    ${links
      .map(
        ([
          name,
          path,
          shape,
        ]) => `<a class="mode" href="${root + path}" ${name === active ? 'aria-current="page"' : ""}>
      <svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round" stroke-linecap="round" aria-hidden="true"><path d="${shape}"/></svg>
      ${name}</a>`,
      )
      .join("")}
    <span class="space"></span>
    <a class="resource" href="https://github.com/xuio/fastspice/blob/main/docs/USER-GUIDE.md">Docs</a>
    <a class="resource" href="https://github.com/xuio/fastspice">GitHub ↗</a>
    ${demo}
  </nav>`;
}
