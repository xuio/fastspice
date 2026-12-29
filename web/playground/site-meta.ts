export const site = "https://xuio.github.io/fastspice/";
export const repo = "https://github.com/xuio/fastspice";

export function structured(
  type: string,
  url: string,
  name: string,
  description: string,
  extra: Record<string, unknown> = {},
) {
  const data = {
    "@context": "https://schema.org",
    "@type": type,
    name,
    url,
    description,
    inLanguage: "en",
    ...extra,
  };
  return `<script type="application/ld+json">${JSON.stringify(data).replaceAll("<", "\\u003c")}</script>`;
}

export function toolMeta(url: string, name: string, description: string) {
  return structured("WebApplication", url, name, description, {
    applicationCategory: "ScienceApplication",
    operatingSystem: "Any",
    browserRequirements: "JavaScript and WebAssembly",
    isAccessibleForFree: true,
    isPartOf: { "@type": "WebSite", name: "FastSpice", url: site },
  });
}
