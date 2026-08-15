import PptxGenJS from "pptxgenjs";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const root = __dirname;
const LOGO = path.join(root, "assets", "brand", "tokito-mark.png");

// Layout
const SLIDE_W = 10;
const SLIDE_H = 5.625;
const MX = 0.55;
const CONTENT_W = SLIDE_W - MX * 2;

const C = {
  bg: "F6F7F9",
  ink: "111827",
  body: "374151",
  mute: "6B7280",
  line: "E5E7EB",
  card: "FFFFFF",
  mint: "0D9F88",
  mintSoft: "E6F7F3",
  indigo: "4F46E5",
  indigoSoft: "EEF0FF",
};

const FONT = "Inter";

function must(p) {
  if (!fs.existsSync(p)) throw new Error(`missing ${p}`);
}

function slide(pptx) {
  const s = pptx.addSlide();
  s.background = { color: C.bg };
  return s;
}

function header(s, page) {
  s.addImage({ path: LOGO, x: MX, y: 0.28, w: 0.32, h: 0.32 });
  s.addText("Tokito", {
    x: MX + 0.42,
    y: 0.3,
    w: 2,
    h: 0.28,
    fontFace: FONT,
    fontSize: 12,
    color: C.mute,
    bold: false,
  });
  s.addText(String(page), {
    x: SLIDE_W - MX - 0.4,
    y: 5.22,
    w: 0.4,
    h: 0.22,
    fontFace: FONT,
    fontSize: 10,
    color: C.mute,
    align: "right",
  });
}

function h1(s, text) {
  s.addText(text, {
    x: MX,
    y: 0.72,
    w: CONTENT_W,
    h: 0.45,
    fontFace: FONT,
    fontSize: 22,
    bold: true,
    color: C.ink,
    margin: 0,
  });
}

function sub(s, text) {
  s.addText(text, {
    x: MX,
    y: 1.22,
    w: CONTENT_W,
    h: 0.34,
    fontFace: FONT,
    fontSize: 13,
    color: C.body,
    margin: 0,
  });
}

function foot(s, text) {
  s.addText(text, {
    x: MX,
    y: 5.0,
    w: CONTENT_W - 0.6,
    h: 0.28,
    fontFace: FONT,
    fontSize: 11,
    color: C.mute,
    margin: 0,
  });
}

/** Equal-width node row with line connectors. Labels stay short so they don't wrap. */
function pipeline(s, pptx, nodes, opts = {}) {
  const y = opts.y ?? 2.1;
  const h = opts.h ?? 1.15;
  const gap = 0.22;
  const n = nodes.length;
  const w = (CONTENT_W - gap * (n - 1)) / n;
  const midY = y + h / 2;

  // connectors behind cards
  for (let i = 0; i < n - 1; i++) {
    const x1 = MX + i * (w + gap) + w;
    const x2 = MX + (i + 1) * (w + gap);
    s.addShape(pptx.ShapeType.rect, {
      x: x1,
      y: midY - 0.01,
      w: x2 - x1,
      h: 0.02,
      fill: { color: C.line },
      line: { color: C.line, width: 0 },
    });
  }

  nodes.forEach((node, i) => {
    const x = MX + i * (w + gap);
    const fill = node.fill || C.card;
    const accent = node.accent || C.indigo;

    s.addShape(pptx.ShapeType.roundRect, {
      x,
      y,
      w,
      h,
      fill: { color: fill },
      line: { color: C.line, width: 1.25 },
      rectRadius: 0.1,
    });
    // top accent bar
    s.addShape(pptx.ShapeType.rect, {
      x: x + 0.12,
      y: y + 0.12,
      w: 0.55,
      h: 0.06,
      fill: { color: accent },
      line: { color: accent, width: 0 },
    });

    s.addText(node.title, {
      x: x + 0.12,
      y: y + 0.3,
      w: w - 0.24,
      h: 0.32,
      fontFace: FONT,
      fontSize: 12,
      bold: true,
      color: C.ink,
      margin: 0,
      valign: "middle",
    });

    if (node.cap) {
      s.addText(node.cap, {
        x: x + 0.12,
        y: y + 0.64,
        w: w - 0.24,
        h: 0.36,
        fontFace: FONT,
        fontSize: 10,
        color: C.mute,
        margin: 0,
        valign: "top",
      });
    }
  });
}

/** Two equal columns */
function twin(s, pptx, left, right, opts = {}) {
  const y = opts.y ?? 1.9;
  const h = opts.h ?? 2.2;
  const gap = 0.3;
  const w = (CONTENT_W - gap) / 2;
  [left, right].forEach((col, i) => {
    const x = MX + i * (w + gap);
    s.addShape(pptx.ShapeType.roundRect, {
      x,
      y,
      w,
      h,
      fill: { color: col.fill || C.card },
      line: { color: C.line, width: 1.25 },
      rectRadius: 0.1,
    });
    s.addShape(pptx.ShapeType.rect, {
      x: x + 0.16,
      y: y + 0.18,
      w: 0.7,
      h: 0.07,
      fill: { color: col.accent || C.indigo },
      line: { width: 0, color: col.accent || C.indigo },
    });
    s.addText(col.title, {
      x: x + 0.16,
      y: y + 0.4,
      w: w - 0.32,
      h: 0.32,
      fontFace: FONT,
      fontSize: 14,
      bold: true,
      color: C.ink,
      margin: 0,
    });
    s.addText(col.lines.join("\n"), {
      x: x + 0.16,
      y: y + 0.85,
      w: w - 0.32,
      h: h - 1.1,
      fontFace: FONT,
      fontSize: 12,
      color: C.body,
      margin: 0,
      valign: "top",
    });
  });
}

/** Stacked rows of equal cards under a parent */
function stackCards(s, pptx, cards, opts = {}) {
  const y0 = opts.y ?? 1.9;
  const h = opts.h ?? 0.95;
  const gap = 0.18;
  const w = opts.w ?? CONTENT_W;
  const x = opts.x ?? MX;
  cards.forEach((card, i) => {
    const y = y0 + i * (h + gap);
    s.addShape(pptx.ShapeType.roundRect, {
      x,
      y,
      w,
      h,
      fill: { color: card.fill || C.card },
      line: { color: C.line, width: 1.25 },
      rectRadius: 0.1,
    });
    s.addShape(pptx.ShapeType.rect, {
      x: x + 0.14,
      y: y + 0.14,
      w: 0.55,
      h: 0.06,
      fill: { color: card.accent || C.indigo },
      line: { width: 0, color: card.accent || C.indigo },
    });
    s.addText(card.title, {
      x: x + 0.14,
      y: y + 0.28,
      w: w - 0.28,
      h: 0.26,
      fontFace: FONT,
      fontSize: 12,
      bold: true,
      color: C.ink,
      margin: 0,
    });
    if (card.cap) {
      s.addText(card.cap, {
        x: x + 0.14,
        y: y + 0.54,
        w: w - 0.28,
        h: 0.28,
        fontFace: FONT,
        fontSize: 10,
        color: C.mute,
        margin: 0,
      });
    }
  });
}

async function main() {
  must(LOGO);
  const pptx = new PptxGenJS();
  pptx.defineLayout({ name: "WIDE", width: SLIDE_W, height: SLIDE_H });
  pptx.layout = "WIDE";
  pptx.author = "Tokito";
  pptx.title = "Behind the scenes of Tokito";

  // 1 Title
  {
    const s = slide(pptx);
    s.addImage({ path: LOGO, x: (SLIDE_W - 0.85) / 2, y: 1.55, w: 0.85, h: 0.85 });
    s.addText("Behind the scenes of Tokito", {
      x: MX,
      y: 2.65,
      w: CONTENT_W,
      h: 0.5,
      fontFace: FONT,
      fontSize: 28,
      bold: true,
      color: C.ink,
      align: "center",
      margin: 0,
    });
    s.addText("how the pieces fit together", {
      x: MX,
      y: 3.25,
      w: CONTENT_W,
      h: 0.35,
      fontFace: FONT,
      fontSize: 14,
      color: C.mute,
      align: "center",
      margin: 0,
    });
  }

  // 2 Chat flow
  {
    const s = slide(pptx);
    header(s, 2);
    h1(s, "What happens when you ask for a board");
    sub(s, "AI suggests edits. You review them. Only then does the schematic change.");
    pipeline(s, pptx, [
      { title: "You ask", cap: "in chat", accent: C.mint },
      { title: "Tokito thinks", cap: "plans the change", accent: C.indigo },
      { title: "You review", cap: "accept or reject", fill: C.mintSoft, accent: C.mint },
      { title: "Schematic", cap: "updates if accepted", accent: C.indigo },
    ]);
    foot(s, "A bad edit on a real board costs money. So nothing writes itself.");
  }

  // 3 Ecosystem
  {
    const s = slide(pptx);
    header(s, 3);
    h1(s, "Three places work happens");
    sub(s, "Your computer, our AI service, our parts catalog.");

    s.addShape(pptx.ShapeType.roundRect, {
      x: MX,
      y: 1.85,
      w: 2.9,
      h: 2.55,
      fill: { color: C.card },
      line: { color: C.line, width: 1.25 },
      rectRadius: 0.1,
    });
    s.addShape(pptx.ShapeType.rect, {
      x: MX + 0.16,
      y: 2.05,
      w: 0.7,
      h: 0.07,
      fill: { color: C.mint },
      line: { width: 0, color: C.mint },
    });
    s.addText("Your computer", {
      x: MX + 0.16,
      y: 2.3,
      w: 2.5,
      h: 0.35,
      fontFace: FONT,
      fontSize: 13,
      bold: true,
      color: C.ink,
      margin: 0,
    });
    s.addText("the Tokito app\nyour project files\nyour local database\nyou click approve", {
      x: MX + 0.16,
      y: 2.8,
      w: 2.5,
      h: 1.4,
      fontFace: FONT,
      fontSize: 12,
      color: C.body,
      margin: 0,
    });

    s.addShape(pptx.ShapeType.rect, {
      x: MX + 2.9,
      y: 2.55,
      w: 0.35,
      h: 0.02,
      fill: { color: C.line },
      line: { width: 0, color: C.line },
    });
    s.addShape(pptx.ShapeType.rect, {
      x: MX + 2.9,
      y: 3.7,
      w: 0.35,
      h: 0.02,
      fill: { color: C.line },
      line: { width: 0, color: C.line },
    });

    stackCards(
      s,
      pptx,
      [
        {
          title: "AI service",
          cap: "api.tokito.dev  ·  login, plans, model calls",
          fill: C.indigoSoft,
          accent: C.indigo,
        },
        {
          title: "Parts catalog",
          cap: "mcp.tokito.dev  ·  symbols and part data",
          fill: C.mintSoft,
          accent: C.mint,
        },
      ],
      { x: MX + 3.35, y: 1.85, w: 3.15, h: 1.15 },
    );

    s.addShape(pptx.ShapeType.roundRect, {
      x: MX + 6.7,
      y: 1.85,
      w: CONTENT_W - 6.7,
      h: 2.55,
      fill: { color: C.card },
      line: { color: C.line, width: 1.25 },
      rectRadius: 0.1,
    });
    s.addShape(pptx.ShapeType.rect, {
      x: MX + 6.86,
      y: 2.05,
      w: 0.7,
      h: 0.07,
      fill: { color: C.mute },
      line: { width: 0, color: C.mute },
    });
    s.addText("Shared code", {
      x: MX + 6.86,
      y: 2.3,
      w: 2.2,
      h: 0.35,
      fontFace: FONT,
      fontSize: 13,
      bold: true,
      color: C.ink,
      margin: 0,
    });
    s.addText("schematic math\nparts client\nUI components", {
      x: MX + 6.86,
      y: 2.8,
      w: 2.2,
      h: 1.3,
      fontFace: FONT,
      fontSize: 12,
      color: C.body,
      margin: 0,
    });

    foot(s, "Parts and models can update without forcing everyone to reinstall the app.");
  }

  // 4 Crates
  {
    const s = slide(pptx);
    header(s, 4);
    h1(s, "How the code is split");
    sub(s, "Each box owns one job so they do not step on each other.");
    pipeline(
      s,
      pptx,
      [
        { title: "App window", cap: "what you click", accent: C.mint },
        { title: "Brain", cap: "chat + database", accent: C.indigo },
        { title: "Parts client", cap: "talks to catalog", fill: C.mintSoft, accent: C.mint },
        { title: "Schematic math", cap: "pins, nets, wires", fill: C.indigoSoft, accent: C.indigo },
        { title: "UI kit", cap: "buttons, cards", accent: C.mute },
      ],
      { y: 2.05, h: 1.25 },
    );
    foot(s, "If everything lived in one pile, every change would break something else.");
  }

  // 5 Data
  {
    const s = slide(pptx);
    header(s, 5);
    h1(s, "Where your data lives");
    sub(s, "The design stays with you. The part library lives online.");
    twin(
      s,
      pptx,
      {
        title: "On your machine",
        accent: C.mint,
        lines: [
          "your projects and BOMs",
          "the schematic document",
          "a local database for the app",
        ],
      },
      {
        title: "Online catalog",
        accent: C.indigo,
        fill: C.mintSoft,
        lines: [
          "part symbols and pinouts",
          "fetched when you need them",
          "not baked into the installer",
        ],
      },
      { y: 1.85, h: 2.35 },
    );
    foot(s, "If we shipped the whole catalog inside the app, it would be outdated immediately.");
  }

  // 6 MCP
  {
    const s = slide(pptx);
    header(s, 6);
    h1(s, "How the app gets parts");
    sub(s, "It asks our catalog service. Answers are treated as plain data, not commands.");
    pipeline(
      s,
      pptx,
      [
        { title: "App asks", cap: "for a part", accent: C.mint },
        { title: "Catalog", cap: "mcp.tokito.dev", fill: C.mintSoft, accent: C.mint },
        { title: "Remembers", cap: "short local cache", accent: C.indigo },
        { title: "Draws it", cap: "on the schematic", accent: C.indigo },
      ],
      { y: 2.0, h: 1.25 },
    );
    s.addText("Anything the catalog returns is marked untrusted before the AI sees it.", {
      x: MX,
      y: 3.55,
      w: CONTENT_W,
      h: 0.3,
      fontFace: FONT,
      fontSize: 13,
      color: C.body,
      margin: 0,
    });
    foot(s, "So a weird datasheet page cannot hijack the chat and start inventing edits.");
  }

  // 7 API
  {
    const s = slide(pptx);
    header(s, 7);
    h1(s, "How AI calls work in production");
    sub(s, "You sign into Tokito. We call the model. You never paste an OpenAI key into the app.");
    pipeline(
      s,
      pptx,
      [
        { title: "Signed-in app", cap: "your Tokito account", accent: C.mint },
        {
          title: "Our AI gateway",
          cap: "api.tokito.dev",
          fill: C.indigoSoft,
          accent: C.indigo,
        },
        { title: "Model vendors", cap: "keys stay with us", accent: C.mute },
      ],
      { y: 2.0, h: 1.35 },
    );
    foot(s, "Thinking and editing still happen on your desktop. The cloud only runs the model.");
  }

  // 8 Agent loop
  {
    const s = slide(pptx);
    header(s, 8);
    h1(s, "What happens inside one chat");
    sub(s, "One side figures out the plan. Another side writes exact edits. You still decide.");
    pipeline(
      s,
      pptx,
      [
        { title: "You", cap: "ask in chat", accent: C.mint },
        { title: "Orchestrator", cap: "runs the loop", accent: C.indigo },
        { title: "Planner", cap: "figures out what", fill: C.indigoSoft, accent: C.indigo },
        { title: "Editor", cap: "writes the edits", fill: C.mintSoft, accent: C.mint },
        { title: "You again", cap: "accept or reject", accent: C.mint },
      ],
      { y: 2.0, h: 1.25 },
    );
    foot(s, "One model trying to think vaguely and write exact edits at once usually fails one of those jobs.");
  }

  // 9 LLM paths
  {
    const s = slide(pptx);
    header(s, 9);
    h1(s, "Same chat code, two ways to reach a model");
    sub(s, "Production goes through Tokito. Local/dev can still talk to a provider directly.");

    s.addShape(pptx.ShapeType.roundRect, {
      x: MX,
      y: 1.9,
      w: 2.4,
      h: 2.35,
      fill: { color: C.card },
      line: { color: C.line, width: 1.25 },
      rectRadius: 0.1,
    });
    s.addShape(pptx.ShapeType.rect, {
      x: MX + 0.16,
      y: 2.1,
      w: 0.7,
      h: 0.07,
      fill: { color: C.indigo },
      line: { width: 0, color: C.indigo },
    });
    s.addText("Chat engine", {
      x: MX + 0.16,
      y: 2.35,
      w: 2.05,
      h: 0.35,
      fontFace: FONT,
      fontSize: 13,
      bold: true,
      color: C.ink,
      margin: 0,
    });
    s.addText("always builds\nthe same kind\nof request", {
      x: MX + 0.16,
      y: 2.85,
      w: 2.05,
      h: 1.1,
      fontFace: FONT,
      fontSize: 12,
      color: C.body,
      margin: 0,
    });

    s.addShape(pptx.ShapeType.rect, {
      x: MX + 2.4,
      y: 3.05,
      w: 0.35,
      h: 0.02,
      fill: { color: C.line },
      line: { width: 0, color: C.line },
    });

    stackCards(
      s,
      pptx,
      [
        {
          title: "For users",
          cap: "through api.tokito.dev with your account",
          fill: C.indigoSoft,
          accent: C.indigo,
        },
        {
          title: "For developers",
          cap: "can point straight at xAI, Anthropic, etc.",
          accent: C.mint,
        },
      ],
      { x: MX + 2.85, y: 1.9, w: 3.4, h: 1.1 },
    );

    s.addShape(pptx.ShapeType.roundRect, {
      x: MX + 6.45,
      y: 1.9,
      w: CONTENT_W - 6.45,
      h: 2.35,
      fill: { color: C.card },
      line: { color: C.line, width: 1.25 },
      rectRadius: 0.1,
    });
    s.addShape(pptx.ShapeType.rect, {
      x: MX + 6.61,
      y: 2.1,
      w: 0.7,
      h: 0.07,
      fill: { color: C.mute },
      line: { width: 0, color: C.mute },
    });
    s.addText("Translators", {
      x: MX + 6.61,
      y: 2.35,
      w: 2.3,
      h: 0.35,
      fontFace: FONT,
      fontSize: 13,
      bold: true,
      color: C.ink,
      margin: 0,
    });
    s.addText("each vendor\nspeaks a slightly\ndifferent API\nwe normalize it", {
      x: MX + 6.61,
      y: 2.85,
      w: 2.3,
      h: 1.2,
      fontFace: FONT,
      fontSize: 12,
      color: C.body,
      margin: 0,
    });

    foot(s, "That is why swapping models does not mean rewriting the whole chat stack.");
  }

  // 10 Rust
  {
    const s = slide(pptx);
    header(s, 10);
    h1(s, "Why the app is written in Rust");
    sub(s, "We need exact geometry and one program that owns UI, data, and chat.");
    pipeline(
      s,
      pptx,
      [
        { title: "Memory-safe", cap: "harder to corrupt", accent: C.mint },
        { title: "Exact points", cap: "pins actually meet", accent: C.indigo },
        { title: "Real desktop", cap: "not a web wrapper", accent: C.mint },
        { title: "Local database", cap: "runs inside the app", accent: C.indigo },
      ],
      { y: 2.0, h: 1.3 },
    );
    foot(s, "Python is great for scripts. It is a bad home for a live schematic editor.");
  }

  // 11 Agents build
  {
    const s = slide(pptx);
    header(s, 11);
    h1(s, "How coding agents work on Tokito");
    sub(s, "Codex, Cursor, and Claude are normal contributors. The repo teaches them the rules.");
    pipeline(
      s,
      pptx,
      [
        { title: "Coding agent", cap: "opens the repo", accent: C.mint },
        { title: "Reads the guide", cap: "AGENTS.md + notes", fill: C.mintSoft, accent: C.mint },
        { title: "Updates board", cap: "what is in progress", accent: C.indigo },
        { title: "Opens a PR", cap: "linked to the issue", fill: C.indigoSoft, accent: C.indigo },
      ],
      { y: 2.0, h: 1.25 },
    );
    foot(s, "Without that, every agent invents its own process and nobody knows what is shipping.");
  }

  // 12 CI
  {
    const s = slide(pptx);
    header(s, 12);
    h1(s, "What has to pass before merge");
    sub(s, "Every pull request runs the same checks on GitHub.");
    pipeline(
      s,
      pptx,
      [
        { title: "Format", cap: "style is consistent", accent: C.mint },
        { title: "Lint", cap: "catch bad patterns", accent: C.indigo },
        { title: "Unit tests", cap: "Windows + Linux", accent: C.mint },
        { title: "Database tests", cap: "Linux only", accent: C.indigo },
        { title: "Deps check", cap: "licenses + advisories", accent: C.mute },
      ],
      { y: 2.05, h: 1.25 },
    );
    foot(s, "Humans and agents both move fast. These checks catch the dumb breaks.");
  }

  const out = path.join(root, "Behind-the-scenes-Tokito.pptx");
  await pptx.writeFile({ fileName: out });
  console.log(`Wrote ${out}`);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
