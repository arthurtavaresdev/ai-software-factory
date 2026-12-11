import type { ReviewFinding } from '@/types/factory';

import { Empty } from './Card';
import { SeverityBadge } from './Status';

export function Findings({ findings }: { findings: ReviewFinding[] }) {
    if (findings.length === 0) {
        return <Empty>A revisão não apontou problemas.</Empty>;
    }
    return (
        <ul className="divide-y divide-zinc-100 dark:divide-zinc-800">
            {findings.map((finding, index) => (
                <li key={index} className="flex flex-col gap-1 py-2 first:pt-0 last:pb-0 sm:flex-row sm:gap-3">
                    <div className="shrink-0">
                        <SeverityBadge severity={finding.severity} />
                    </div>
                    <div className="min-w-0 text-sm">
                        {finding.file && (
                            <code className="mr-2 text-xs text-zinc-500 dark:text-zinc-400">
                                {finding.file}
                                {finding.line !== null && `:${finding.line}`}
                            </code>
                        )}
                        <span className="text-zinc-800 dark:text-zinc-200">{finding.message}</span>
                    </div>
                </li>
            ))}
        </ul>
    );
}
