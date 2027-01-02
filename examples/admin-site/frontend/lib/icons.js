import { html } from "tessera";

const BRAND_SHAPES = [
  ["rect", { x: "3.5", y: "3.5", width: "7", height: "7", rx: "1.5" }],
  ["rect", { x: "13.5", y: "3.5", width: "7", height: "7", rx: "1.5" }],
  ["rect", { x: "3.5", y: "13.5", width: "7", height: "7", rx: "1.5" }],
  ["path", { d: "M13.5 17h7M17 13.5v7" }]
];

const ICONS = {
  sites: [
    ["rect", { x: "3", y: "4", width: "18", height: "16", rx: "3" }],
    ["path", { d: "M3 9h18M7 14h4" }]
  ],
  refresh: [
    ["path", { d: "M20 11a8 8 0 1 0 1.8 6" }],
    ["path", { d: "M20 4v7h-7" }]
  ],
  plus: [["path", { d: "M12 5v14M5 12h14" }]],
  globe: [
    ["circle", { cx: "12", cy: "12", r: "9" }],
    ["path", { d: "M3 12h18M12 3a14 14 0 0 1 0 18M12 3a14 14 0 0 0 0 18" }]
  ],
  check: [["path", { d: "M5 12.5l4.5 4.5L19 6.5" }]],
  checkCircle: [
    ["circle", { cx: "12", cy: "12", r: "9" }],
    ["path", { d: "M8 12.2l2.8 2.8L16.5 9" }]
  ],
  alert: [
    ["path", { d: "M12 3l9 16H3z" }],
    ["path", { d: "M12 9v5M12 17h.01" }]
  ],
  copy: [
    ["rect", { x: "9", y: "9", width: "11", height: "11", rx: "2" }],
    ["path", { d: "M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1" }]
  ],
  sliders: [
    ["path", { d: "M4 7h10M18 7h2M4 17h2M10 17h10" }],
    ["circle", { cx: "16", cy: "7", r: "2" }],
    ["circle", { cx: "8", cy: "17", r: "2" }]
  ],
  code: [["path", { d: "M8 6l-5 6 5 6M16 6l5 6-5 6M14 4l-4 16" }]],
  search: [
    ["circle", { cx: "10.5", cy: "10.5", r: "6" }],
    ["path", { d: "M15 15l5 5" }]
  ],
  x: [["path", { d: "M6 6l12 12M18 6L6 18" }]],
  key: [
    ["circle", { cx: "8", cy: "16", r: "3" }],
    ["path", { d: "M10.5 13.5L19 5M16 8l2 2M13 11l2 2" }]
  ],
  box: [
    ["path", { d: "M4 7l8-4 8 4v10l-8 4-8-4z" }],
    ["path", { d: "M4 7l8 4 8-4M12 11v10" }]
  ],
  logout: [
    ["path", { d: "M10 17l5-5-5-5" }],
    ["path", { d: "M15 12H3" }],
    ["path", { d: "M15 4h4a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2h-4" }]
  ],
  chevron: [["path", { d: "M9 6l6 6-6 6" }]],
  folder: [
    ["path", { d: "M3.5 7.5A2.5 2.5 0 0 1 6 5h3.2l2 2H18a2.5 2.5 0 0 1 2.5 2.5v7A2.5 2.5 0 0 1 18 19H6a2.5 2.5 0 0 1-2.5-2.5z" }]
  ],
  folderOpen: [
    ["path", { d: "M3.5 8A2.5 2.5 0 0 1 6 5.5h3.2l2 2H18a2.5 2.5 0 0 1 2.5 2.5v.5" }],
    ["path", { d: "M4.2 10h17l-1.8 7.2A2 2 0 0 1 17.5 19h-11a2 2 0 0 1-2-1.6z" }]
  ],
  upload: [
    ["path", { d: "M12 16V4" }],
    ["path", { d: "M7 9l5-5 5 5" }],
    ["path", { d: "M4 16v3a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1v-3" }]
  ],
  save: [
    ["path", { d: "M5 3h11l3 3v15H5z" }],
    ["path", { d: "M8 3v6h8V3" }],
    ["path", { d: "M8 21v-7h8v7" }]
  ],
  trash: [
    ["path", { d: "M4 7h16" }],
    ["path", { d: "M9 7V4h6v3" }],
    ["path", { d: "M7 7l1 13h8l1-13" }],
    ["path", { d: "M10 11v5M14 11v5" }]
  ],
  find: [
    ["circle", { cx: "10.5", cy: "10.5", r: "5.5" }],
    ["path", { d: "M15 15l5 5" }]
  ],
  reset: [
    ["path", { d: "M4 12a8 8 0 1 1 2.3 5.6" }],
    ["path", { d: "M4 5v7h7" }]
  ],
  close: [["path", { d: "M6 6l12 12M18 6L6 18" }]],
  collapse: [
    ["path", { d: "M7 9l5-5 5 5" }],
    ["path", { d: "M7 15l5 5 5-5" }]
  ],
  fileRoot: [
    ["path", { d: "M4 7.5A2.5 2.5 0 0 1 6.5 5h4l2 2h5A2.5 2.5 0 0 1 20 9.5v7a2.5 2.5 0 0 1-2.5 2.5h-11A2.5 2.5 0 0 1 4 16.5z" }],
    ["path", { d: "M8 12h8M8 15h5" }]
  ],
  keyboard: [
    ["rect", { x: "3", y: "6", width: "18", height: "12", rx: "2" }],
    ["path", { d: "M7 10h.01M10.5 10h.01M14 10h.01M17.5 10h.01M7 14h10" }]
  ]
};

function renderShapes(shapes) {
  for (let i = 0; i < shapes.length; i += 1) {
    const tag = shapes[i][0];
    const attrs = shapes[i][1];
    html[tag](attrs);
  }
}

function svgBox(shapes) {
  html.svg(
    {
      viewBox: "0 0 24 24",
      fill: "none",
      stroke: "currentColor",
      "stroke-width": "1.8",
      "stroke-linecap": "round",
      "stroke-linejoin": "round"
    },
    () => {
      renderShapes(shapes);
    }
  );
}

export function icon(name, className) {
  html.span(
    {
      class: "icon" + (className ? " " + className : ""),
      "aria-hidden": "true"
    },
    () => {
      svgBox(ICONS[name] || []);
    }
  );
}

export function brandMark() {
  html.span(
    { class: "brand-mark", "aria-hidden": "true" },
    () => {
      svgBox(BRAND_SHAPES);
    }
  );
}
