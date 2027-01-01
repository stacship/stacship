import type { Space } from '@/types';

export const count = (value: number) => value.toLocaleString();

/** US dollars. Small amounts matter here: one answer of a model often costs less than a cent. */
export const money = (value: number) =>
    value.toLocaleString(undefined, {
        style: 'currency',
        currency: 'USD',
        currencyDisplay: 'narrowSymbol',
        maximumFractionDigits: value > 0 && value < 1 ? 4 : 2,
    });

/** Such as `1.2 MB`. The same as `in_words` in src/services/storage_space.rs. */
export function bytes(value: number) {
    const [unit, name] =
        value >= 1e9 ? [1e9, 'GB'] : value >= 1e6 ? [1e6, 'MB'] : value >= 1e3 ? [1e3, 'KB'] : [1, 'bytes'];

    return `${Math.floor((value * 10) / unit) / 10} ${name}`;
}

/** Such as `1.2 MB of 1 GB`. */
export const space = ({ used, limit }: Space) => (limit === null ? used : `${used} of ${limit}`);

/** Such as `January 2027`, for `2027-01`. */
export const month = (value: string) =>
    new Date(`${value}-15`).toLocaleString(undefined, { month: 'long', year: 'numeric' });

export const time = (value: string) =>
    new Date(value).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });

export const clock = (value: string) => new Date(value).toLocaleTimeString(undefined, { timeStyle: 'medium' });

/** Such as `4 s`, `2 min 5 s` or `3 h 20 min`. */
export const duration = (from: string, to: string) =>
    seconds(Math.max(0, Math.round((Date.parse(to) - Date.parse(from)) / 1000)));

export function seconds(total: number) {
    const [days, hours, minutes] = [total / 86400, (total % 86400) / 3600, (total % 3600) / 60].map(Math.floor);
    const parts = [`${days} d`, `${hours} h`, `${minutes} min`, `${total % 60} s`];
    const first = [days, hours, minutes, 1].findIndex((amount) => amount > 0);

    return parts
        .slice(first, first + 2)
        .filter((part, index) => index === 0 || !part.startsWith('0 '))
        .join(' ');
}

/** A day without a time, such as `2027-02-01`. */
export const date = (day: string) => new Date(`${day}T12:00:00`).toLocaleDateString(undefined, { dateStyle: 'long' });
