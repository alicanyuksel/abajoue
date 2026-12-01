import { type KeyboardEvent, useRef } from "react";

type Props<T extends string | number> = {
  /** Id of the heading that names the group. */
  labelledBy: string;
  choices: readonly T[];
  value: T;
  label: (choice: T) => string;
  onChoose: (choice: T) => void;
  /** Extra class on the track, to change how the choices are laid out. */
  className?: string;
};

/**
 * One choice among a few, as a pill track: a radio group, with the arrow
 * keys moving along the choices (and choosing as they go).
 */
export function ChoiceGroup<T extends string | number>({
  labelledBy,
  choices,
  value,
  label,
  onChoose,
  className,
}: Props<T>) {
  const groupRef = useRef<HTMLDivElement>(null);

  const onKeyDown = (event: KeyboardEvent) => {
    const step = { ArrowLeft: -1, ArrowUp: -1, ArrowRight: 1, ArrowDown: 1 }[event.key];
    if (!step) return;
    event.preventDefault();
    const index = Math.max(0, Math.min(choices.length - 1, choices.indexOf(value) + step));
    onChoose(choices[index]);
    window.requestAnimationFrame(() =>
      groupRef.current?.querySelectorAll<HTMLElement>('[role="radio"]')[index]?.focus(),
    );
  };

  return (
    <div
      className={className ? `choices ${className}` : "choices"}
      role="radiogroup"
      aria-labelledby={labelledBy}
      ref={groupRef}
      onKeyDown={onKeyDown}
    >
      {choices.map((choice) => (
        <button
          key={choice}
          type="button"
          role="radio"
          aria-checked={choice === value}
          tabIndex={choice === value ? 0 : -1}
          className="choice"
          onClick={() => onChoose(choice)}
        >
          {label(choice)}
        </button>
      ))}
    </div>
  );
}
