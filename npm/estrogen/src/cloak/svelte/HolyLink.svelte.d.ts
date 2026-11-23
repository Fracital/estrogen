import type { Component, Snippet } from 'svelte';
import type { CloakLinkProps } from '../props.js';

declare const HolyLink: Component<CloakLinkProps & { children?: Snippet }>;
export default HolyLink;
