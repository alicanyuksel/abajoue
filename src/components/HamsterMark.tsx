type Props = {
  size?: number;
  /** Changes on every capture: the cheeks puff each time. */
  puffKey?: string | number;
  className?: string;
};

/** A hamster face whose cheeks (the abajoues) are the accent color. */
export function HamsterMark({ size = 22, puffKey, className }: Props) {
  return (
    <svg
      className={className}
      width={size}
      height={size}
      viewBox="0 0 32 32"
      aria-hidden="true"
    >
      <circle cx="8.5" cy="8" r="3.6" fill="var(--ink)" />
      <circle cx="23.5" cy="8" r="3.6" fill="var(--ink)" />
      <g key={puffKey} className="mark-cheeks">
        <circle className="mark-cheek" cx="6.8" cy="20.5" r="6.2" fill="var(--accent)" />
        <circle className="mark-cheek" cx="25.2" cy="20.5" r="6.2" fill="var(--accent)" />
      </g>
      <ellipse cx="16" cy="17" rx="10.2" ry="10" fill="var(--ink)" />
      <circle cx="12.2" cy="15" r="1.5" fill="var(--bg)" />
      <circle cx="19.8" cy="15" r="1.5" fill="var(--bg)" />
      <ellipse cx="16" cy="19.4" rx="1.6" ry="1.1" fill="var(--accent)" />
    </svg>
  );
}
