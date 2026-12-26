import type { ReactNode } from 'react';

function Svg({ size = 18, w = 1.75, children }: { size?: number; w?: number; children: ReactNode }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={w}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {children}
    </svg>
  );
}

type P = { size?: number };

export const Search = ({ size }: P) => (
  <Svg size={size}>
    <circle cx="11" cy="11" r="6.5" />
    <path d="m16 16 4.5 4.5" />
  </Svg>
);
export const Plus = ({ size }: P) => (
  <Svg size={size} w={1.8}>
    <path d="M12 5v14M5 12h14" />
  </Svg>
);
/** New chat: a pencil on a page. */
export const NewChatIc = ({ size }: P) => (
  <Svg size={size}>
    <path d="M11 4.5H6.5a2 2 0 0 0-2 2v11a2 2 0 0 0 2 2h11a2 2 0 0 0 2-2V13" />
    <path d="M17.6 3.9a1.9 1.9 0 0 1 2.7 2.7L12.5 14.4 9 15l.6-3.5z" />
  </Svg>
);
export const ThreadsIc = ({ size }: P) => (
  <Svg size={size} w={1.7}>
    <path d="M4 5.5h16v10H9l-5 4z" />
  </Svg>
);
export const InboxIc = ({ size }: P) => (
  <Svg size={size} w={1.7}>
    <path d="M3 13h5l1.5 2.5h5L16 13h5" />
    <path d="M5.5 5h13L21 13v6H3v-6z" />
  </Svg>
);
export const WorkIc = ({ size }: P) => (
  <Svg size={size} w={1.7}>
    <rect x="3.5" y="4" width="7" height="16" rx="1.5" />
    <rect x="13.5" y="4" width="7" height="10" rx="1.5" />
  </Svg>
);
export const AgentIc = ({ size }: P) => (
  <Svg size={size} w={1.7}>
    <rect x="4" y="7" width="16" height="12" rx="3" />
    <path d="M12 7V4M9 13h.01M15 13h.01" />
  </Svg>
);
export const NodeIc = ({ size }: P) => (
  <Svg size={size} w={1.7}>
    <rect x="3.5" y="5" width="17" height="11" rx="2" />
    <path d="M8 20h8M12 16v4" />
  </Svg>
);
/** A cog: a wheel with eight square teeth and a hole (Settings). */
export const Gear = ({ size = 16 }: P) => (
  <Svg size={size} w={1.6}>
    <path d="M10.23 4.61L10.28 2.15L13.72 2.15L13.77 4.61A7.6 7.6 0 0 1 15.97 5.52L17.75 3.82L20.18 6.25L18.48 8.03A7.6 7.6 0 0 1 19.39 10.23L21.85 10.28L21.85 13.72L19.39 13.77A7.6 7.6 0 0 1 18.48 15.97L20.18 17.75L17.75 20.18L15.97 18.48A7.6 7.6 0 0 1 13.77 19.39L13.72 21.85L10.28 21.85L10.23 19.39A7.6 7.6 0 0 1 8.03 18.48L6.25 20.18L3.82 17.75L5.52 15.97A7.6 7.6 0 0 1 4.61 13.77L2.15 13.72L2.15 10.28L4.61 10.23A7.6 7.6 0 0 1 5.52 8.03L3.82 6.25L6.25 3.82L8.03 5.52A7.6 7.6 0 0 1 10.23 4.61Z" />
    <circle cx="12" cy="12" r="3.2" />
  </Svg>
);
export const ChevDown = ({ size = 14 }: P) => (
  <Svg size={size}>
    <path d="m7 10 5 5 5-5" />
  </Svg>
);
export const ChevRight = ({ size = 14 }: P) => (
  <Svg size={size}>
    <path d="m9.5 6 6 6-6 6" />
  </Svg>
);
export const Back = ({ size = 22 }: P) => (
  <Svg size={size} w={2}>
    <path d="m15 5-7 7 7 7" />
  </Svg>
);
export const Check = ({ size = 12 }: P) => (
  <Svg size={size} w={2.6}>
    <path d="m5 12.5 4.5 4.5L19 7.5" />
  </Svg>
);
export const FileIc = ({ size = 16 }: P) => (
  <Svg size={size}>
    <path d="M7 3.5h7l4 4V20.5H7z" />
    <path d="M14 3.5v4h4M10 12h5M10 15.5h5" />
  </Svg>
);
export const ImageIc = ({ size = 16 }: P) => (
  <Svg size={size}>
    <rect x="3" y="4" width="18" height="16" rx="2" />
    <circle cx="8.5" cy="9.5" r="1.5" />
    <path d="M4 18l5-5 4 4 3-3 5 5" />
  </Svg>
);
export const CanvasIc = ({ size = 16 }: P) => (
  <Svg size={size}>
    <rect x="3" y="4" width="10" height="9" rx="1.5" />
    <rect x="16" y="4" width="5" height="9" rx="1.5" />
    <rect x="3" y="16" width="18" height="4.5" rx="1.5" />
  </Svg>
);
export const DownloadIc = ({ size = 16 }: P) => (
  <Svg size={size}>
    <path d="M12 4v11m-5-5l5 5 5-5M5 20h14" />
  </Svg>
);
export const DetailsIc = ({ size }: P) => (
  <Svg size={size}>
    <rect x="3.5" y="4.5" width="17" height="15" rx="2" />
    <path d="M15 4.5v15" />
  </Svg>
);
export const ArrowUp = ({ size = 16 }: P) => (
  <Svg size={size} w={2.2}>
    <path d="M12 19V5M6 11l6-6 6 6" />
  </Svg>
);
export const ArchiveIc = ({ size = 16 }: P) => (
  <Svg size={size}>
    <path d="M3.5 4.5h17v4h-17zM5 8.5V19.5h14V8.5M10 12.5h4" />
  </Svg>
);
/** Out of the archive: the box with an arrow up. */
export const UnarchiveIc = ({ size = 16 }: P) => (
  <Svg size={size}>
    <path d="M3.5 4.5h17v4h-17zM5 8.5V19.5h14V8.5M12 17v-5.5M9.5 13.5 12 11l2.5 2.5" />
  </Svg>
);
export const Close = ({ size = 18 }: P) => (
  <Svg size={size}>
    <path d="M6 6l12 12M18 6 6 18" />
  </Svg>
);
export const External = ({ size = 14 }: P) => (
  <Svg size={size}>
    <path d="M14 4h6v6M20 4l-9 9M18 14v5H5V6h5" />
  </Svg>
);
/** The file on its own page. */
export const FullPageIc = ({ size = 16 }: P) => (
  <Svg size={size}>
    <path d="M14 4h6v6M20 4l-7 7M10 20H4v-6M4 20l7-7" />
  </Svg>
);
export const MinusIc = ({ size = 16 }: P) => (
  <Svg size={size} w={1.8}>
    <path d="M5 12h14" />
  </Svg>
);
export const Retry = ({ size = 15 }: P) => (
  <Svg size={size}>
    <path d="M4.5 12a7.5 7.5 0 1 0 2.2-5.3M4.5 4.5v3.7h3.7" />
  </Svg>
);
export const Alarm = ({ size = 16 }: P) => (
  <Svg size={size}>
    <circle cx="12" cy="13" r="7" />
    <path d="M12 9.5V13l2.2 2M4.5 5 7 2.8M19.5 5 17 2.8" />
  </Svg>
);
export const UserIc = ({ size }: P) => (
  <Svg size={size}>
    <circle cx="12" cy="8.5" r="3.5" />
    <path d="M5 20c.8-3.6 3.6-5.5 7-5.5s6.2 1.9 7 5.5" />
  </Svg>
);
export const UsersIc = ({ size }: P) => (
  <Svg size={size}>
    <circle cx="9" cy="8.5" r="3.2" />
    <path d="M3 19.5c.7-3.2 3-5 6-5s5.3 1.8 6 5M15.5 5.6a3.2 3.2 0 0 1 0 6M17.5 14.8c1.8.6 3 2.2 3.5 4.7" />
  </Svg>
);
export const CubeIc = ({ size }: P) => (
  <Svg size={size}>
    <path d="m12 3 8 4.5v9L12 21l-8-4.5v-9z" />
    <path d="m4 7.5 8 4.5 8-4.5M12 12v9" />
  </Svg>
);
export const BranchIc = ({ size }: P) => (
  <Svg size={size}>
    <circle cx="6.5" cy="5.5" r="2" />
    <circle cx="6.5" cy="18.5" r="2" />
    <circle cx="17.5" cy="7.5" r="2" />
    <path d="M6.5 7.5v9M17.5 9.5c0 4-5 3.5-9.5 7" />
  </Svg>
);
export const FolderIc = ({ size }: P) => (
  <Svg size={size}>
    <path d="M3.5 6.5a1.5 1.5 0 0 1 1.5-1.5h4l2 2.5h8a1.5 1.5 0 0 1 1.5 1.5v8.5a1.5 1.5 0 0 1-1.5 1.5H5a1.5 1.5 0 0 1-1.5-1.5z" />
  </Svg>
);
export const Copy = ({ size = 15 }: P) => (
  <Svg size={size}>
    <rect x="8.5" y="8.5" width="11" height="11" rx="2" />
    <path d="M15.5 8.5V6a1.5 1.5 0 0 0-1.5-1.5H6A1.5 1.5 0 0 0 4.5 6v8A1.5 1.5 0 0 0 6 15.5h2.5" />
  </Svg>
);
export const StopIc = ({ size = 14 }: P) => (
  <svg width={size} height={size} viewBox="0 0 24 24" aria-hidden="true">
    <rect x="6" y="6" width="12" height="12" rx="2" fill="currentColor" />
  </svg>
);
/** Ask (the project, an agent): a four-point spark, as on the boards. */
export const AskIc = ({ size }: P) => (
  <Svg size={size}>
    <path d="M12 3.5 13.8 9l5.7 1.2-5.7 1.6L12 17.5l-1.8-5.7L4.5 10.2 10.2 9z" />
  </Svg>
);
/** Filter: three lines, each shorter. */
export const FilterIc = ({ size }: P) => (
  <Svg size={size}>
    <path d="M4 6h16M7 12h10M10 18h4" />
  </Svg>
);
/** Dock at the right: a window with its right column filled. */
export const DockIc = ({ size = 16 }: P) => (
  <Svg size={size}>
    <rect x="3.5" y="4.5" width="17" height="15" rx="2" />
    <path d="M14 4.5v15" />
  </Svg>
);
/** Float: a small window over a large one. */
export const FloatIc = ({ size = 16 }: P) => (
  <Svg size={size}>
    <rect x="3.5" y="4.5" width="17" height="15" rx="2" />
    <rect x="11" y="11" width="6.5" height="5.5" rx="1" />
  </Svg>
);
/** Minimize: one line at the bottom. */
export const MinIc = ({ size = 16 }: P) => (
  <Svg size={size}>
    <path d="M6 17h12" />
  </Svg>
);
/** Add the selection: a text cursor with a plus. */
export const SelectionIc = ({ size = 16 }: P) => (
  <Svg size={size}>
    <path d="M4 6h10M4 12h7M4 18h5M17 12v8M13 16h8" />
  </Svg>
);
/** A pull request: a branch that joins another. */
export const PrIc = ({ size = 16 }: P) => (
  <Svg size={size}>
    <circle cx="6.5" cy="6" r="2.2" />
    <circle cx="6.5" cy="18" r="2.2" />
    <circle cx="17.5" cy="18" r="2.2" />
    <path d="M6.5 8.2v7.6M17.5 15.8V9.5a3 3 0 0 0-3-3H12M14.2 4 11.7 6.5 14.2 9" />
  </Svg>
);
/** Speak: a microphone. */
export const MicIc = ({ size = 18 }: P) => (
  <Svg size={size}>
    <rect x="9" y="3.5" width="6" height="11" rx="3" />
    <path d="M5.5 11.5a6.5 6.5 0 0 0 13 0M12 18v3" />
  </Svg>
);
