import type { Cheek } from "../lib/types";
import { HamsterMark } from "./HamsterMark";

type Props = { cheek: Cheek; query: string };

export function EmptyState({ cheek, query }: Props) {
  if (query) {
    return (
      <div className="empty" id="pouch">
        <h2>Rien trouvé.</h2>
        <p>
          Aucun{cheek === "text" ? " texte" : "e capture"} ne contient « {query} ».
        </p>
      </div>
    );
  }

  return (
    <div className="empty" id="pouch">
      <HamsterMark size={56} className="empty-mark" />
      <h2>Joue vide.</h2>
      {cheek === "text" ? (
        <p>
          Copie un bout de texte avec <kbd>⌘</kbd> <kbd>C</kbd>, il atterrit ici.
        </p>
      ) : (
        <p>
          Fais <kbd>⌃</kbd> <kbd>⇧</kbd> <kbd>⌘</kbd> <kbd>4</kbd> pour capturer une zone directement
          dans le presse-papier.
        </p>
      )}
    </div>
  );
}
