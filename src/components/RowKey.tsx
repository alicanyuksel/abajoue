type Props = {
  /** Rank in the visible list, from 0. */
  index: number;
  selected: boolean;
};

/**
 * The end of a row: ↵ on the selected one (what Enter does), otherwise the
 * ⌘1 to ⌘9 shortcut of the first nine. Always the same width, so the text
 * does not shift when the selection moves. Hidden from screen readers: the
 * listbox already announces the selection, and these are only hints.
 */
export function RowKey({ index, selected }: Props) {
  return (
    <span className="row-key" aria-hidden="true">
      {selected ? <span className="row-enter">↵</span> : index < 9 && <kbd>⌘{index + 1}</kbd>}
    </span>
  );
}
