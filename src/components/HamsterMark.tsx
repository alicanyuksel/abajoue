import hamster from "../assets/hamster.png";

type Props = {
  /** Height in CSS pixels; the width follows the logo's proportions. */
  size?: number;
  /** Changes on every capture: the hamster puffs each time. */
  puffKey?: string | number;
  className?: string;
};

/**
 * Abajoue's hamster, cheeks full. The image comes from
 * assets/brand/logo-wordmark.png (see scripts/brand-assets.swift).
 */
export function HamsterMark({ size = 30, puffKey, className }: Props) {
  const classes = ["mark", puffKey !== undefined && "mark-puff", className].filter(Boolean).join(" ");
  return (
    <img
      // Remounted on each capture, which replays the puff.
      key={puffKey}
      className={classes}
      src={hamster}
      alt=""
      height={size}
      draggable={false}
    />
  );
}
