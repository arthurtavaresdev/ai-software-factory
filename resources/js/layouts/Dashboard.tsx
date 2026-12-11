import { Head, Link } from '@inertiajs/react';
import type { ReactNode } from 'react';

export interface Crumb {
    label: string;
    href?: string;
}

export function DashboardLayout({
    title,
    crumbs = [],
    children,
}: {
    title: string;
    crumbs?: Crumb[];
    children: ReactNode;
}) {
    return (
        <>
            <Head title={`${title} · Fábrica`} />
            <div className="min-h-screen bg-zinc-50 text-zinc-900 dark:bg-zinc-950 dark:text-zinc-100">
                <header className="border-b border-zinc-200 bg-white dark:border-zinc-800 dark:bg-zinc-900">
                    <div className="mx-auto flex max-w-7xl items-center gap-3 px-6 py-3 text-sm">
                        <Link href="/" className="font-semibold">
                            AI Software Factory
                        </Link>
                        {crumbs.map((crumb, index) => (
                            <span key={index} className="flex items-center gap-3 text-zinc-500 dark:text-zinc-400">
                                <span aria-hidden>/</span>
                                {crumb.href ? (
                                    <Link href={crumb.href} className="hover:text-zinc-900 dark:hover:text-zinc-100">
                                        {crumb.label}
                                    </Link>
                                ) : (
                                    <span className="text-zinc-900 dark:text-zinc-100">{crumb.label}</span>
                                )}
                            </span>
                        ))}
                    </div>
                </header>
                <main className="mx-auto flex max-w-7xl flex-col gap-6 px-6 py-6">
                    {crumbs.length > 0 && <BackLink crumbs={crumbs} />}
                    {children}
                </main>
            </div>
        </>
    );
}

function BackLink({ crumbs }: { crumbs: Crumb[] }) {
    const parent = [...crumbs].reverse().find((crumb) => crumb.href);
    const href = parent?.href ?? '/';
    const label = parent?.label ?? 'Rodadas';

    return (
        <Link
            href={href}
            className="inline-flex w-fit items-center gap-2 rounded-md border border-zinc-200 bg-white px-3 py-1.5 text-sm text-zinc-700 shadow-sm hover:bg-zinc-100 hover:text-zinc-900 dark:border-zinc-800 dark:bg-zinc-900 dark:text-zinc-300 dark:hover:bg-zinc-800 dark:hover:text-zinc-100"
        >
            <span aria-hidden>←</span>
            Voltar para {label}
        </Link>
    );
}

export function External({ href, children }: { href: string; children: ReactNode }) {
    return (
        <a
            href={href}
            target="_blank"
            rel="noreferrer"
            className="text-sky-700 underline-offset-2 hover:underline dark:text-sky-400"
        >
            {children}
        </a>
    );
}
