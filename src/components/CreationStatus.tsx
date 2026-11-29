export default function CreationStatus({ error, onRetry }: { error?: string; onRetry: () => void }) {
  if (!error) {
    return <span className="creation-sync-spinner" role="status" aria-label="Enregistrement en cours" title="Enregistrement en cours" />;
  }
  return (
    <span className="creation-sync-error" role="status" title={error}>
      <span>À confirmer</span>
      <button className="btn btn-ghost btn-sm" onClick={(event) => { event.stopPropagation(); onRetry(); }}>Réessayer</button>
    </span>
  );
}
