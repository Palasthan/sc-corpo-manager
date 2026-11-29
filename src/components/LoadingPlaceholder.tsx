export function Skeleton({ width = '100%', label }: { width?: string; label?: string }) {
  return <span className="loading-skeleton" style={{ width }} role={label ? 'status' : undefined}
    aria-label={label} aria-hidden={label ? undefined : true} />;
}

export function SkeletonRows({ widths, rows = 3, label = 'Chargement du tableau' }: {
  widths: string[];
  rows?: number;
  label?: string;
}) {
  return Array.from({ length: rows }, (_, row) => (
    <tr className="loading-table-row" key={row}>
      {widths.map((width, column) => (
        <td key={column}><Skeleton width={width} label={row === 0 && column === 0 ? label : undefined} /></td>
      ))}
    </tr>
  ));
}

export function SkeletonList({ rows = 2, label = 'Chargement de la liste' }: { rows?: number; label?: string }) {
  return Array.from({ length: rows }, (_, row) => (
    <li className="list-row loading-list-row" key={row}>
      <Skeleton width={row % 2 ? '58%' : '72%'} label={row === 0 ? label : undefined} />
      <Skeleton width="16%" />
    </li>
  ));
}
