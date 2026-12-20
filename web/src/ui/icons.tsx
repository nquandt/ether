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
export const Gear = ({ size = 16 }: P) => (
  <Svg size={size}>
    <circle cx="12" cy="12" r="3" />
    <path d="M12 3v2.5M12 18.5V21M3 12h2.5M18.5 12H21M5.6 5.6l1.8 1.8M16.6 16.6l1.8 1.8M5.6 18.4l1.8-1.8M16.6 7.4l1.8-1.8" />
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
