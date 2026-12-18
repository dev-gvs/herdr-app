import { View, div } from "gpui-kit";
import { TextView } from "gpui-base";

export default class ChipBaseline extends View {
  render() {
    return div().size_full().bg("#ffffff").text_size(14).line_height("23px")
      .text_color("#000000")
      .child(TextView.markdown("chips", "installer [installer](test://file)")
        .text_style({ link_underline: false })
        .link_chip({ prefix: "test://", color: "#00ff00", weight: 500 }));
  }
}
