export type ToastMessage = { key: number; text: string; tone: "info" | "error" };

export function Toast({ toast }: { toast: ToastMessage | null }) {
  return (
    <div className="toast-slot" role="status" aria-live="polite">
      {toast && (
        <div key={toast.key} className={`toast toast-${toast.tone}`}>
          {toast.text}
        </div>
      )}
    </div>
  );
}
