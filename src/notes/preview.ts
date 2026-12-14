import MarkdownIt from "markdown-it";

export const md = new MarkdownIt({ html: false, linkify: true, breaks: true });

// 正文里的 `images/xxx.png` 换成本地协议：原图从收藏目录直接给 WebView。
const fallbackImage = (tokens: any[], index: number, options: any, _env: unknown, self: any) =>
  self.renderToken(tokens, index, options);
const imageRule = md.renderer.rules.image ?? fallbackImage;
md.renderer.rules.image = (tokens, index, options, env, self) => {
  const token = tokens[index];
  const src = String(token.attrGet("src") ?? "");
  const match = /^\.?\/?images\/(.+)$/.exec(src);
  if (match) {
    // markdown-it already percent-encodes Unicode and spaces. Escape a literal
    // filename '#' without encoding the existing %XX sequences a second time.
    const file = match[1].replaceAll("#", "%23");
    token.attrSet("src", "http://hbnote.localhost/" + file);
  }
  token.attrSet("loading", "lazy");
  return imageRule(tokens, index, options, env, self);
};

const linkRule = md.renderer.rules.link_open ?? fallbackImage;
md.renderer.rules.link_open = (tokens, index, options, env, self) => {
  tokens[index].attrSet("rel", "noopener noreferrer");
  return linkRule(tokens, index, options, env, self);
};
