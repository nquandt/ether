/**
 * Whether this Ether is a company's deployment (Microsoft Entra sign-in, the
 * `entra` of GET /setup), for the texts made outside a component. A component
 * uses `useCompany` of api/hooks.ts. main.tsx keeps this copy current.
 */
let company = false;

export function setCompany(on: boolean): void {
  company = on;
}

export const isCompany = (): boolean => company;
