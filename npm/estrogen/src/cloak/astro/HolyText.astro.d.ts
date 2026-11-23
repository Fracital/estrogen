import type { AstroComponentFactory } from 'astro/runtime/server/index.js';
import type { CloakTextProps } from '../props.js';

declare const HolyText: AstroComponentFactory &
	((
		props: CloakTextProps & {
			plain?: boolean;
			spanHost?: boolean;
			[attribute: string]: unknown;
		},
	) => unknown);
export default HolyText;
