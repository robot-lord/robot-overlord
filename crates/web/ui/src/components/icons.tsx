// The UI's icons: single paths in 24-unit boxes, filled in the text colour
// (about a 1.9-unit stroke, square joins). Always next to a real label or
// inside a control that has an `aria-label`: the SVG itself is hidden from
// assistive technology. No emoji and no text glyphs as icons.

export const ICON = {
  mic: "M12 14a3 3 0 0 0 3-3V5a3 3 0 0 0-6 0v6a3 3 0 0 0 3 3zm5-3a5 5 0 0 1-10 0H5a7 7 0 0 0 6 6.92V21h2v-3.08A7 7 0 0 0 19 11h-2z",
  stop: "M7 7h10v10H7z",
  up: "M12 7.5l6.5 6.5-1.4 1.4L12 10.3l-5.1 5.1-1.4-1.4z",
  down: "M12 16.5L5.5 10l1.4-1.4 5.1 5.1 5.1-5.1 1.4 1.4z",
  left: "M7.5 12L14 5.5l1.4 1.4-5.1 5.1 5.1 5.1-1.4 1.4z",
  right: "M16.5 12L10 18.5l-1.4-1.4 5.1-5.1-5.1-5.1L10 5.5z",
  enter:
    "M19 6v5a3 3 0 0 1-3 3H8.8l3.1 3.1-1.4 1.4L5 13l5.5-5.5 1.4 1.4L8.8 12H16a1 1 0 0 0 1-1V6z",
  more: "M6 10.5a1.5 1.5 0 1 1 0 3 1.5 1.5 0 0 1 0-3zm6 0a1.5 1.5 0 1 1 0 3 1.5 1.5 0 0 1 0-3zm6 0a1.5 1.5 0 1 1 0 3 1.5 1.5 0 0 1 0-3z",
  keyboard:
    "M4 6h16a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2zm0 2v8h16V8zm1.5 1.5h2v2h-2zm3.5 0h2v2H9zm3.5 0h2v2h-2zm3.5 0h2v2h-2zM8 13.5h8v1.5H8z",
  hide: "M4 3h16a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2zm0 2v7h16V5zm2 1.5h2v2H6zm3.5 0h2v2h-2zm3.5 0h2v2h-2zm3.5 0h2v2h-2zM12 21.5l-3.5-3.5 1.4-1.4 2.1 2.1 2.1-2.1 1.4 1.4z",
  close:
    "M6.4 5l5.6 5.6L17.6 5 19 6.4 13.4 12l5.6 5.6-1.4 1.4-5.6-5.6L6.4 19 5 17.6l5.6-5.6L5 6.4z",
  /** Back to the list (a chevron, as `left`). */
  back: "M7.5 12L14 5.5l1.4 1.4-5.1 5.1 5.1 5.1-1.4 1.4z",
  /** A row's disclosure (as `right`). */
  chevron: "M16.5 12L10 18.5l-1.4-1.4 5.1-5.1-5.1-5.1L10 5.5z",
  gear: "M10.19 4.62L10.37 1.93 13.63 1.93 13.81 4.62 14.91 4.98 15.94 5.5 17.97 3.73 20.27 6.03 18.5 8.06 19.02 9.09 19.38 10.19 22.07 10.37 22.07 13.63 19.38 13.81 19.02 14.91 18.5 15.94 20.27 17.97 17.97 20.27 15.94 18.5 14.91 19.02 13.81 19.38 13.63 22.07 10.37 22.07 10.19 19.38 9.09 19.02 8.06 18.5 6.03 20.27 3.73 17.97 5.5 15.94 4.98 14.91 4.62 13.81 1.93 13.63 1.93 10.37 4.62 10.19 4.98 9.09 5.5 8.06 3.73 6.03 6.03 3.73 8.06 5.5 9.09 4.98zM8.6 12a3.4 3.4 0 1 0 6.8 0a3.4 3.4 0 1 0-6.8 0z",
  plus: "M11 5h2v6h6v2h-6v6h-2v-6H5v-2h6z",
  check: "M9.5 17.9L3.8 12.2l1.4-1.4 4.3 4.3 9.3-9.3 1.4 1.4z",
  /** Newest first (the list's order, not reversed). */
  arrowDown: "M11 4h2v12.2l4.6-4.6 1.4 1.4-7 7-7-7 1.4-1.4 4.6 4.6z",
  /** Oldest first (the list's order reversed). */
  arrowUp: "M11 20h2V7.8l4.6 4.6 1.4-1.4-7-7-7 7 1.4 1.4 4.6-4.6z",
  /** The list's order (sort, then up or down). */
  sort: "M7 19V8.8l-2.6 2.6L3 10l5-5 5 5-1.4 1.4L9 8.8V19zM17 5v10.2l2.6-2.6L21 14l-5 5-5-5 1.4-1.4 2.6 2.6V5z",
  pin: "M8 3h8v2h-1v5l3 3v2h-5v6h-2v-6H6v-2l3-3V5H8z",
  star: "M12 3.1L14.41 9.28 21.04 9.66 15.9 13.87 17.58 20.29 12 16.7 6.42 20.29 8.1 13.87 2.96 9.66 9.59 9.28z",
  branch:
    "M4.2 5.5a2.8 2.8 0 1 1 5.6 0a2.8 2.8 0 1 1-5.6 0zM6 5.5a1 1 0 1 0 2 0a1 1 0 1 0-2 0zM4.2 18.5a2.8 2.8 0 1 1 5.6 0a2.8 2.8 0 1 1-5.6 0zM6 18.5a1 1 0 1 0 2 0a1 1 0 1 0-2 0zM14.2 5.5a2.8 2.8 0 1 1 5.6 0a2.8 2.8 0 1 1-5.6 0zM16 5.5a1 1 0 1 0 2 0a1 1 0 1 0-2 0zM7.95 8.3L7.95 15.7 6.05 15.7 6.05 8.3zM17.95 8.3L17.95 10 16.05 10 16.05 8.3zM17.59 10.62L8.69 15.92 7.71 14.28 16.61 8.98z",
  copy: "M4 4h10v2H6v8H4zm4 4h12v12H8zm2 2v8h8v-8z",
  paste: "M9 2h6v4H9zM5 4h3v2H7v13h10V6h-1V4h3v17H5z",
  /** Write a line. */
  text: "M4 6h16v2H4zm0 5h16v2H4zm0 5h10v2H4z",
} as const;

export function Icon({ d, size = 20 }: { d: string; size?: number }) {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} aria-hidden="true">
      <path fill="currentColor" d={d} />
    </svg>
  );
}
