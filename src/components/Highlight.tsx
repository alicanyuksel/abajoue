/**
 * Wraps every match of the search in <mark>. Splitting with the regex (and
 * not with indexes from toLowerCase) keeps the marks aligned on any
 * character, emoji and accents included.
 */
export function Highlight({ text, pattern }: { text: string; pattern: RegExp | null }) {
  if (!pattern) return <>{text}</>;
  const parts = text.split(new RegExp(`(${pattern.source})`, "giu"));
  return (
    <>
      {parts.map((part, i) =>
        // Captured matches land on odd indexes.
        i % 2 === 1 ? <mark key={i}>{part}</mark> : part,
      )}
    </>
  );
}
