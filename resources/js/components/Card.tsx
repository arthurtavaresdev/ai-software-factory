import type { ReactNode } from 'react';

export function Card({ title, aside, children }: { title?: ReactNode; aside?: ReactNode; children: ReactNode }) {
    return (
        <section className="rounded-xl bg-white shadow-sm ring-1 ring-zinc-200 dark:bg-zinc-900 dark:ring-zinc-800">
            {title && (
                <header className="flex items-center justify-between gap-4 border-b border-zinc-200 px-5 py-3 dark:border-zinc-800">
                    <h2 className="text-sm font-semibold text-zinc-900 dark:text-zinc-100">{title}</h2>
                    {aside}
                </header>
            )}
            <div className="px-5 py-4">{children}</div>
        </section>
    );
}

export function Empty({ children }: { children: ReactNode }) {
    return <p className="text-sm text-zinc-500 dark:text-zinc-400">{children}</p>;
}

export function Stat({ label, value }: { label: string; value: ReactNode }) {
    return (
        <div className="rounded-xl bg-white px-4 py-3 shadow-sm ring-1 ring-zinc-200 dark:bg-zinc-900 dark:ring-zinc-800">
            <dt className="text-xs text-zinc-500 dark:text-zinc-400">{label}</dt>
            <dd className="mt-1 text-xl font-semibold text-zinc-900 tabular-nums dark:text-zinc-100">{value}</dd>
        </div>
    );
}
