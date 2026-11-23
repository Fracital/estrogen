import { defineComponent, h, type PropType } from 'vue';
import './elements.js';
import { linkElementProps, textElementProps } from './props.js';

export const HolyText = defineComponent({
	name: 'HolyText',
	inheritAttrs: false,
	props: {
		text: { type: String, default: '' },
		ciphertext: String,
		ellipsis: Boolean,
		revealForBots: Boolean,
	},
	setup(props, { attrs }) {
		return () => {
			const { attributes, placeholder } = textElementProps(props);
			return h('holy-text', { ...attrs, ...attributes }, placeholder);
		};
	},
});

export const HolyLink = defineComponent({
	name: 'HolyLink',
	inheritAttrs: false,
	props: {
		href: String,
		hrefCipher: String,
		target: String as PropType<string>,
	},
	setup(props, { attrs, slots }) {
		return () =>
			h(
				'holy-link',
				{ ...attrs, ...linkElementProps(props) },
				slots.default?.(),
			);
	},
});
