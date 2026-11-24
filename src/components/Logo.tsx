export function LogoMark({ size = 34 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 64 64" className="logo-mark">
      <defs>
        <linearGradient id="lg" x1="0" y1="0" x2="1" y2="1">
          <stop offset="0" stopColor="#ffb347" />
          <stop offset="0.5" stopColor="#ff3d81" />
          <stop offset="1" stopColor="#7b5cff" />
        </linearGradient>
      </defs>
      <rect x="2" y="2" width="60" height="60" rx="16" fill="#0d0f18" />
      <rect x="2.5" y="2.5" width="59" height="59" rx="15.5" fill="none" stroke="url(#lg)" strokeOpacity="0.55" />
      <circle cx="32" cy="32" r="19" fill="none" stroke="url(#lg)" strokeWidth="4" />
      <path d="M27 22.5 L43 32 L27 41.5 Z" fill="url(#lg)" />
    </svg>
  );
}
