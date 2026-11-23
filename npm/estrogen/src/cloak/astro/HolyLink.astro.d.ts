import type { AstroComponentFactory } from 'astro/runtime/server/index.js';
import type { CloakLinkProps } from '../props.js';

declare const HolyLink: AstroComponentFactory &
	((
		props: CloakLinkProps & {
			plain?: boolean;
			spanHost?: boolean;
			text?: string;
			labelCiphertext?: string;
			[attribute: string]: unknown;
		},
	) => unknown);
export default HolyLink;
